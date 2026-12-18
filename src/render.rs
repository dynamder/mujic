//! Validation, scheduling, bus mixing and offline rendering for the DAW-shaped `Session`.
//!
//! Signal flow:
//!   MIDI clips -> SoundFont (rustysynth) ┐
//!   audio clips -> hound + rubato       ┴> track FX (fundsp) -> gain/pan -> bus
//!   bus -> bus FX -> gain/pan -> parent bus ... -> master FX -> WAV (hound)

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{anyhow, bail, ensure, Context, Result};
use rustysynth::SoundFont;

use crate::audio::{load_wav_resampled, write_wav_stereo, DecodedAudio, DEFAULT_SAMPLE_RATE};
use crate::effects;
use crate::music::{
    beat_to_seconds, format_beat, AudioClip, AudioEffect, Bus, MidiClip, NoteEvent, Session,
    SoundFontSource, SoundSource, TrackKind, MASTER_BUS,
};
use crate::soundfont::{self, TimedNote, RELEASE_TAIL_SECONDS};

/// Safety limit for the prototype's offline renderer.
pub const MAX_RENDER_SECONDS: f64 = 900.0;
const SAMPLE_RATE_RANGE: std::ops::RangeInclusive<u32> = 16_000..=192_000;

#[derive(Clone, Debug)]
pub struct BusSummary {
    pub name: String,
    pub parent: String,
    pub fx: Vec<String>,
    pub gain: f64,
    pub pan: f64,
}

#[derive(Clone, Debug)]
pub struct TrackSummary {
    pub name: String,
    pub kind: &'static str,
    pub clips: usize,
    pub notes: usize,
    pub dropped_notes: usize,
    pub trimmed_notes: usize,
    pub source: String,
    pub bus: String,
    pub fx: Vec<String>,
    pub gain: f64,
    pub pan: f64,
}

#[derive(Clone, Debug)]
pub struct Inspection {
    pub tempo: f64,
    /// End of the MIDI timeline in beats.
    pub midi_beats: crate::music::Beat,
    pub midi_beats_text: String,
    /// MIDI timeline converted to seconds at the session tempo.
    pub midi_span_seconds: f64,
    /// End of the audio timeline in real seconds (independent of tempo).
    pub audio_span_seconds: f64,
    /// The longer of the MIDI and audio timelines, in seconds.
    pub span_seconds: f64,
    pub render_seconds: f64,
    pub sample_rate: u32,
    pub master_fx: Vec<String>,
    pub buses: Vec<BusSummary>,
    pub tracks: Vec<TrackSummary>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct RenderReport {
    pub sample_rate: u32,
    pub frames: usize,
    pub seconds: f64,
    pub peak: f32,
    pub peak_before_normalize: f32,
    pub normalized: bool,
}

impl RenderReport {
    pub fn peak_dbfs(&self) -> f64 {
        linear_to_dbfs(self.peak)
    }

    pub fn peak_before_normalize_dbfs(&self) -> f64 {
        linear_to_dbfs(self.peak_before_normalize)
    }
}

pub fn linear_to_dbfs(linear: f32) -> f64 {
    if linear <= 0.0 {
        f64::NEG_INFINITY
    } else {
        20.0 * (linear as f64).log10()
    }
}

// ---------------------------------------------------------------------------
// Prepared render graph
// ---------------------------------------------------------------------------

struct PreparedSession {
    total_frames: usize,
    master_fx: Vec<AudioEffect>,
    bus_order: Vec<String>,
    buses: Vec<PreparedBus>,
    tracks: Vec<PreparedTrack>,
    inspection: Inspection,
}

struct PreparedBus {
    name: String,
    parent: String,
    fx: Vec<AudioEffect>,
    gain: f64,
    pan: f64,
}

struct PreparedTrack {
    name: String,
    bus: String,
    fx: Vec<AudioEffect>,
    gain: f64,
    pan: f64,
    source: PreparedSource,
}

enum PreparedSource {
    Midi {
        source: SoundFontSource,
        soundfont: Arc<SoundFont>,
        notes: Vec<TimedNote>,
    },
    Audio {
        clips: Vec<PreparedAudioClip>,
    },
}

struct PreparedAudioClip {
    start_frame: usize,
    length_frames: usize,
    offset_frames: usize,
    gain: f64,
    asset: Rc<DecodedAudio>,
}

fn resolve_asset(project_root: &Path, source: &str) -> PathBuf {
    let path = Path::new(source);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        project_root.join(path)
    }
}

fn beat_to_frame(beat: crate::music::Beat, tempo: f64, sample_rate: u32) -> usize {
    let seconds = beat_to_seconds(beat, tempo);
    (seconds * sample_rate as f64).round().max(0.0) as usize
}

// ---------------------------------------------------------------------------
// Inspection and validation
// ---------------------------------------------------------------------------

/// Validate and inspect a session without rendering audio. Audio clips and SoundFonts are
/// opened and checked so errors surface before any output file is created.
pub fn inspect(session: &Session, project_root: &Path, sample_rate: u32) -> Result<Inspection> {
    Ok(prepare(session, project_root, sample_rate)?.inspection)
}

fn prepare(session: &Session, project_root: &Path, sample_rate: u32) -> Result<PreparedSession> {
    ensure!(
        SAMPLE_RATE_RANGE.contains(&sample_rate),
        "unsupported sample rate {sample_rate}; expected 16000..=192000"
    );
    ensure!(
        session.tempo.is_finite() && (20.0..=400.0).contains(&session.tempo),
        "session tempo must be in 20..=400 BPM, got {}",
        session.tempo
    );

    // --- buses -------------------------------------------------------------
    let mut bus_map: BTreeMap<String, &Bus> = BTreeMap::new();
    for bus in &session.buses {
        crate::music::validate_bus_or_track_name(&bus.name, "bus").map_err(|m| anyhow!(m))?;
        ensure!(
            bus.parent == MASTER_BUS || !bus.parent.is_empty(),
            "bus `{}` has an empty parent",
            bus.name
        );
        validate_strip(bus.gain, bus.pan, &format!("bus `{}`", bus.name))?;
        validate_effects(&bus.fx, sample_rate, &format!("bus `{}`", bus.name))?;
        if bus_map.insert(bus.name.clone(), bus).is_some() {
            bail!("duplicate bus `{}`", bus.name);
        }
    }
    for bus in &session.buses {
        ensure!(
            bus.parent == MASTER_BUS || bus_map.contains_key(&bus.parent),
            "bus `{}` routes to unknown parent `{}` (expected `{MASTER_BUS}` or one of: {})",
            bus.name,
            bus.parent,
            bus_names_preview(&bus_map)
        );
    }
    validate_effects(&session.master_fx, sample_rate, "master bus")?;
    let bus_order = bus_processing_order(&session.buses)?;

    // --- tracks: names, routing, strip settings ---------------------------
    let mut track_names: BTreeMap<String, ()> = BTreeMap::new();
    for track in &session.tracks {
        crate::music::validate_bus_or_track_name(&track.name, "track").map_err(|m| anyhow!(m))?;
        ensure!(
            track.bus == MASTER_BUS || bus_map.contains_key(&track.bus),
            "track `{}` routes to unknown bus `{}` (expected `{MASTER_BUS}` or one of: {})",
            track.name,
            track.bus,
            bus_names_preview(&bus_map)
        );
        validate_strip(track.gain, track.pan, &format!("track `{}`", track.name))?;
        validate_effects(&track.fx, sample_rate, &format!("track `{}`", track.name))?;
        if track_names.insert(track.name.clone(), ()).is_some() {
            bail!("duplicate track `{}`", track.name);
        }
    }

    // --- clips, sources and assets ----------------------------------------
    let mut soundfont_cache: HashMap<PathBuf, Arc<SoundFont>> = HashMap::new();
    let mut audio_cache: HashMap<PathBuf, Rc<DecodedAudio>> = HashMap::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut midi_beats = crate::music::Beat::from_integer(0);
    let mut audio_end_seconds = 0.0_f64;
    let mut prepared_tracks: Vec<PreparedTrack> = Vec::new();
    let mut track_summaries: Vec<TrackSummary> = Vec::new();

    for track in &session.tracks {
        match &track.kind {
            TrackKind::Midi { source, clips } => {
                let ordered = ordered_midi_clips(clips, &track.name)?;
                for clip in &ordered {
                    midi_beats = midi_beats.max(clip.end());
                }

                let SoundSource::SoundFont(sf_source) = source;
                ensure!(
                    !sf_source.path.trim().is_empty(),
                    "track `{}` has an empty SoundFont path",
                    track.name
                );
                ensure!(
                    (0..=128).contains(&sf_source.bank),
                    "track `{}` SoundFont bank must be in 0..=128, got {}",
                    track.name,
                    sf_source.bank
                );
                ensure!(
                    (0..=127).contains(&sf_source.program),
                    "track `{}` SoundFont program must be in 0..=127, got {}",
                    track.name,
                    sf_source.program
                );
                ensure!(
                    sf_source.gain.is_finite() && (0.0..=2.0).contains(&sf_source.gain),
                    "track `{}` SoundFont gain must be in 0..=2, got {}",
                    track.name,
                    sf_source.gain
                );

                let resolved = resolve_asset(project_root, &sf_source.path);
                let soundfont = load_or_cached_soundfont(&mut soundfont_cache, &resolved)
                    .with_context(|| format!("track `{}` SoundFont", track.name))?;
                let preset_name =
                    soundfont::preset_name(&soundfont, sf_source.bank, sf_source.program)
                        .with_context(|| {
                            format!("track `{}` uses SoundFont `{}`", track.name, sf_source.path)
                        })?;

                let mut notes: Vec<TimedNote> = Vec::new();
                let mut dropped_notes = 0usize;
                let mut trimmed_notes = 0usize;
                for clip in &ordered {
                    for event in &clip.pattern.events {
                        validate_note_event(event, &track.name)?;
                        if event.start >= clip.length {
                            dropped_notes += 1;
                            continue;
                        }
                        // The clip boundary acts as a hard note-off ceiling; the source's
                        // release tail still rings past it because the track tail accounts for it.
                        let gate_end_local = event.end().min(clip.length);
                        if gate_end_local < event.end() {
                            trimmed_notes += 1;
                        }
                        let start_beat = clip.at + event.start;
                        let end_beat = clip.at + gate_end_local;
                        let start_frame = beat_to_frame(start_beat, session.tempo, sample_rate);
                        let mut end_frame = beat_to_frame(end_beat, session.tempo, sample_rate);
                        if end_frame <= start_frame {
                            end_frame = start_frame + 1;
                        }
                        notes.push(TimedNote {
                            start_frame,
                            end_frame,
                            pitch: event.pitch,
                            velocity: event.velocity,
                        });
                    }
                }

                let source_summary = format!(
                    "soundfont(\"{}\", bank {}:program {} \"{}\", gain {:.2})",
                    sf_source.path, sf_source.bank, sf_source.program, preset_name, sf_source.gain
                );
                track_summaries.push(TrackSummary {
                    name: track.name.clone(),
                    kind: "midi",
                    clips: ordered.len(),
                    notes: notes.len(),
                    dropped_notes,
                    trimmed_notes,
                    source: source_summary,
                    bus: track.bus.clone(),
                    fx: effect_summaries(&track.fx),
                    gain: track.gain,
                    pan: track.pan,
                });
                prepared_tracks.push(PreparedTrack {
                    name: track.name.clone(),
                    bus: track.bus.clone(),
                    fx: track.fx.clone(),
                    gain: track.gain,
                    pan: track.pan,
                    source: PreparedSource::Midi {
                        source: sf_source.clone(),
                        soundfont,
                        notes,
                    },
                });
            }

            TrackKind::Audio { clips } => {
                let ordered = ordered_audio_clips(clips, &track.name)?;
                let mut prepared_clips = Vec::new();
                for clip in &ordered {
                    audio_end_seconds = audio_end_seconds.max(clip.end_seconds());
                    ensure!(
                        clip.offset_seconds.is_finite() && clip.offset_seconds >= 0.0,
                        "audio track `{}` has a clip with invalid offset {} seconds",
                        track.name,
                        clip.offset_seconds
                    );
                    ensure!(
                        clip.gain.is_finite() && (0.0..=4.0).contains(&clip.gain),
                        "audio track `{}` has a clip with gain {} outside 0..=4",
                        track.name,
                        clip.gain
                    );
                    let resolved = resolve_asset(project_root, &clip.source);
                    let asset = load_or_cached_audio(&mut audio_cache, &resolved, sample_rate)
                        .with_context(|| format!("audio track `{}` clip asset", track.name))?;

                    let start_frame =
                        (clip.at_seconds * sample_rate as f64).round().max(0.0) as usize;
                    let length_frames =
                        ((clip.length_seconds * sample_rate as f64).round().max(1.0)) as usize;
                    let offset_frames =
                        (clip.offset_seconds * sample_rate as f64).round().max(0.0) as usize;

                    if offset_frames >= asset.frames() {
                        warnings.push(format!(
                            "audio track `{}` clip at {:.3}s: offset {:.3}s is past the end of `{}`; the clip is silent",
                            track.name,
                            clip.at_seconds,
                            clip.offset_seconds,
                            clip.source
                        ));
                    } else if offset_frames + length_frames > asset.frames() {
                        warnings.push(format!(
                            "audio track `{}` clip at {:.3}s: `{}` ends before the clip does; its trailing part is silence",
                            track.name,
                            clip.at_seconds,
                            clip.source
                        ));
                    }

                    prepared_clips.push(PreparedAudioClip {
                        start_frame,
                        length_frames,
                        offset_frames,
                        gain: clip.gain,
                        asset,
                    });
                }

                track_summaries.push(TrackSummary {
                    name: track.name.clone(),
                    kind: "audio",
                    clips: ordered.len(),
                    notes: 0,
                    dropped_notes: 0,
                    trimmed_notes: 0,
                    source: format!("{} audio clip(s)", ordered.len()),
                    bus: track.bus.clone(),
                    fx: effect_summaries(&track.fx),
                    gain: track.gain,
                    pan: track.pan,
                });
                prepared_tracks.push(PreparedTrack {
                    name: track.name.clone(),
                    bus: track.bus.clone(),
                    fx: track.fx.clone(),
                    gain: track.gain,
                    pan: track.pan,
                    source: PreparedSource::Audio {
                        clips: prepared_clips,
                    },
                });
            }
        }
    }

    // --- tails and total render length ------------------------------------
    let master_fx_tail: f64 = session
        .master_fx
        .iter()
        .map(AudioEffect::tail_seconds)
        .sum();
    let mut max_tail = 0.0_f64;

    for track in &prepared_tracks {
        let (has_content, source_tail) = match &track.source {
            PreparedSource::Midi { notes, .. } => {
                let non_empty = !notes.is_empty();
                (
                    non_empty,
                    if non_empty { RELEASE_TAIL_SECONDS } else { 0.0 },
                )
            }
            PreparedSource::Audio { clips } => {
                let non_empty = clips
                    .iter()
                    .any(|clip| clip.offset_frames < clip.asset.frames() && clip.length_frames > 0);
                (non_empty, 0.0)
            }
        };
        if !has_content {
            continue;
        }
        let track_fx_tail: f64 = track.fx.iter().map(AudioEffect::tail_seconds).sum();
        let mut bus_chain_tail = 0.0_f64;
        let mut cursor = track.bus.as_str();
        let mut steps = 0usize;
        while cursor != MASTER_BUS {
            let bus = bus_map.get(cursor).ok_or_else(|| {
                anyhow!("track `{}` routes to unknown bus `{cursor}`", track.name)
            })?;
            bus_chain_tail += bus.fx.iter().map(AudioEffect::tail_seconds).sum::<f64>();
            cursor = bus.parent.as_str();
            steps += 1;
            ensure!(
                steps <= bus_map.len() + 1,
                "bus routing cycle detected while computing tails for track `{}`",
                track.name
            );
        }
        let total_tail = source_tail + track_fx_tail + bus_chain_tail + master_fx_tail;
        max_tail = max_tail.max(total_tail);
    }

    let midi_span_seconds = beat_to_seconds(midi_beats, session.tempo);
    let audio_span_seconds = audio_end_seconds.max(0.0);
    let span_seconds = midi_span_seconds.max(audio_span_seconds);
    // Padding lets every release/fade reach silence; buffers include room for all estimated tails.
    let render_seconds = span_seconds + max_tail + 0.25;
    ensure!(
        render_seconds.is_finite() && render_seconds <= MAX_RENDER_SECONDS,
        "render would last {:.1} s, exceeding the prototype limit of {:.0} s",
        render_seconds,
        MAX_RENDER_SECONDS
    );
    let total_frames = (render_seconds * sample_rate as f64).ceil() as usize + 1;

    let inspection = Inspection {
        tempo: session.tempo,
        midi_beats,
        midi_beats_text: format_beat(midi_beats),
        midi_span_seconds,
        audio_span_seconds,
        span_seconds,
        render_seconds,
        sample_rate,
        master_fx: effect_summaries(&session.master_fx),
        buses: session
            .buses
            .iter()
            .map(|bus| BusSummary {
                name: bus.name.clone(),
                parent: bus.parent.clone(),
                fx: effect_summaries(&bus.fx),
                gain: bus.gain,
                pan: bus.pan,
            })
            .collect(),
        tracks: track_summaries,
        warnings,
    };

    Ok(PreparedSession {
        total_frames,
        master_fx: session.master_fx.clone(),
        bus_order,
        buses: session
            .buses
            .iter()
            .map(|bus| PreparedBus {
                name: bus.name.clone(),
                parent: bus.parent.clone(),
                fx: bus.fx.clone(),
                gain: bus.gain,
                pan: bus.pan,
            })
            .collect(),
        tracks: prepared_tracks,
        inspection,
    })
}

fn bus_names_preview(bus_map: &BTreeMap<String, &Bus>) -> String {
    if bus_map.is_empty() {
        "no user buses".to_string()
    } else {
        bus_map
            .keys()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn load_or_cached_soundfont(
    cache: &mut HashMap<PathBuf, Arc<SoundFont>>,
    path: &Path,
) -> Result<Arc<SoundFont>> {
    if let Some(soundfont) = cache.get(path) {
        return Ok(soundfont.clone());
    }
    let soundfont = soundfont::load_soundfont(path)?;
    cache.insert(path.to_path_buf(), soundfont.clone());
    Ok(soundfont)
}

fn load_or_cached_audio(
    cache: &mut HashMap<PathBuf, Rc<DecodedAudio>>,
    path: &Path,
    sample_rate: u32,
) -> Result<Rc<DecodedAudio>> {
    if let Some(asset) = cache.get(path) {
        return Ok(asset.clone());
    }
    let asset = Rc::new(load_wav_resampled(path, sample_rate)?);
    cache.insert(path.to_path_buf(), asset.clone());
    Ok(asset)
}

fn effect_summaries(effects: &[AudioEffect]) -> Vec<String> {
    effects.iter().map(AudioEffect::summary).collect()
}

fn validate_strip(gain: f64, pan: f64, context: &str) -> Result<()> {
    ensure!(
        gain.is_finite() && (0.0..=2.0).contains(&gain),
        "{context} gain must be in 0..=2, got {gain}"
    );
    ensure!(
        pan.is_finite() && (-1.0..=1.0).contains(&pan),
        "{context} pan must be in -1..=1, got {pan}"
    );
    Ok(())
}

fn validate_effects(effects: &[AudioEffect], sample_rate: u32, context: &str) -> Result<()> {
    for effect in effects {
        let valid = match effect {
            AudioEffect::Delay {
                time,
                feedback,
                mix,
            } => {
                time.is_finite()
                    && (0.001..=5.0).contains(time)
                    && feedback.is_finite()
                    && (0.0..=0.95).contains(feedback)
                    && mix.is_finite()
                    && (0.0..=1.0).contains(mix)
            }
            AudioEffect::Reverb {
                room_size,
                decay,
                damping,
                mix,
            } => {
                room_size.is_finite()
                    && (5.0..=50.0).contains(room_size)
                    && decay.is_finite()
                    && (0.05..=15.0).contains(decay)
                    && damping.is_finite()
                    && (0.0..=1.0).contains(damping)
                    && mix.is_finite()
                    && (0.0..=1.0).contains(mix)
            }
            AudioEffect::Lowpass { cutoff, q } | AudioEffect::Highpass { cutoff, q } => {
                cutoff.is_finite()
                    && (20.0..=20_000.0).contains(cutoff)
                    && *cutoff <= sample_rate as f64 * 0.45
                    && q.is_finite()
                    && (0.1..=20.0).contains(q)
            }
            AudioEffect::Bell {
                frequency,
                q,
                gain_db,
            }
            | AudioEffect::LowShelf {
                frequency,
                q,
                gain_db,
            }
            | AudioEffect::HighShelf {
                frequency,
                q,
                gain_db,
            } => {
                frequency.is_finite()
                    && (20.0..=20_000.0).contains(frequency)
                    && *frequency <= sample_rate as f64 * 0.45
                    && q.is_finite()
                    && (0.1..=20.0).contains(q)
                    && gain_db.is_finite()
                    && (-24.0..=24.0).contains(gain_db)
            }
            AudioEffect::Saturate { drive, mix } => {
                drive.is_finite()
                    && (1.0..=10.0).contains(drive)
                    && mix.is_finite()
                    && (0.0..=1.0).contains(mix)
            }
            AudioEffect::Chorus { rate, depth, mix } => {
                rate.is_finite()
                    && (0.05..=5.0).contains(rate)
                    && depth.is_finite()
                    && (0.001..=0.05).contains(depth)
                    && mix.is_finite()
                    && (0.0..=1.0).contains(mix)
            }
            AudioEffect::Gain { gain_db } => {
                gain_db.is_finite() && (-48.0..=24.0).contains(gain_db)
            }
            AudioEffect::Limiter { attack, release } => {
                attack.is_finite()
                    && (0.001..=0.5).contains(attack)
                    && release.is_finite()
                    && (0.01..=5.0).contains(release)
            }
        };
        ensure!(
            valid,
            "{context} contains an invalid effect for sample rate {sample_rate}: {}",
            effect.summary()
        );
    }
    Ok(())
}

fn validate_note_event(event: &NoteEvent, track: &str) -> Result<()> {
    ensure!(
        event.start >= crate::music::Beat::from_integer(0),
        "track `{track}` contains a note with a negative start beat"
    );
    ensure!(
        event.duration > crate::music::Beat::from_integer(0),
        "track `{track}` contains a note with a non-positive duration"
    );
    ensure!(
        (0..=127).contains(&event.pitch),
        "track `{track}` contains a note with pitch {} outside MIDI 0..=127",
        event.pitch
    );
    ensure!(
        (1..=127).contains(&event.velocity),
        "track `{track}` contains a note with velocity {} outside 1..=127",
        event.velocity
    );
    Ok(())
}

fn ordered_midi_clips<'a>(clips: &'a [MidiClip], track: &str) -> Result<Vec<&'a MidiClip>> {
    let mut ordered: Vec<&MidiClip> = clips.iter().collect();
    ordered.sort_by_key(|clip| clip.at);
    let mut previous: Option<(crate::music::Beat, crate::music::Beat)> = None;
    for clip in &ordered {
        ensure!(
            clip.at >= crate::music::Beat::from_integer(0),
            "MIDI track `{track}` has a clip with negative start beat {}",
            format_beat(clip.at)
        );
        ensure!(
            clip.length > crate::music::Beat::from_integer(0),
            "MIDI track `{track}` has a clip with non-positive length at beat {}",
            format_beat(clip.at)
        );
        if let Some((previous_start, previous_end)) = previous {
            ensure!(
                clip.at >= previous_end,
                "clips overlap on MIDI track `{track}`: a clip at beat {} overlaps the previous clip (beat {}..{})",
                format_beat(clip.at),
                format_beat(previous_start),
                format_beat(previous_end)
            );
        }
        previous = Some((clip.at, clip.end()));
    }
    Ok(ordered)
}

fn ordered_audio_clips<'a>(clips: &'a [AudioClip], track: &str) -> Result<Vec<&'a AudioClip>> {
    let mut ordered: Vec<&AudioClip> = clips.iter().collect();
    ordered.sort_by(|left, right| left.at_seconds.total_cmp(&right.at_seconds));
    let mut previous: Option<(f64, f64)> = None;
    for clip in &ordered {
        ensure!(
            clip.at_seconds.is_finite() && clip.at_seconds >= 0.0,
            "audio track `{track}` has a clip with invalid start time {} seconds",
            clip.at_seconds
        );
        ensure!(
            clip.length_seconds.is_finite() && clip.length_seconds > 0.0,
            "audio track `{track}` has a clip with non-positive length {} seconds at {:.3}s",
            clip.length_seconds,
            clip.at_seconds
        );
        if let Some((previous_start, previous_end)) = previous {
            const EPSILON: f64 = 1e-9;
            ensure!(
                clip.at_seconds + EPSILON >= previous_end,
                "clips overlap on audio track `{track}`: a clip at {:.3}s overlaps the previous clip ({:.3}s..{:.3}s)",
                clip.at_seconds,
                previous_start,
                previous_end
            );
        }
        previous = Some((clip.at_seconds, clip.end_seconds()));
        ensure!(
            !clip.source.trim().is_empty(),
            "audio track `{track}` has a clip with an empty asset path"
        );
    }
    Ok(ordered)
}

/// Return bus names in processing order: every child bus appears before its parent.
fn bus_processing_order(buses: &[Bus]) -> Result<Vec<String>> {
    let mut children: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for bus in buses {
        children
            .entry(bus.parent.clone())
            .or_default()
            .push(bus.name.clone());
    }

    fn visit(
        name: &str,
        children: &BTreeMap<String, Vec<String>>,
        state: &mut HashMap<String, u8>,
        order: &mut Vec<String>,
    ) -> Result<()> {
        match state.get(name).copied() {
            Some(1) => bail!("bus routing cycle detected at `{name}`"),
            Some(2) => return Ok(()),
            _ => {}
        }
        state.insert(name.to_string(), 1);
        if let Some(kids) = children.get(name) {
            for kid in kids {
                visit(kid, children, state, order)?;
            }
        }
        state.insert(name.to_string(), 2);
        if name != MASTER_BUS {
            order.push(name.to_string());
        }
        Ok(())
    }

    let mut state: HashMap<String, u8> = HashMap::new();
    let mut order = Vec::new();
    visit(MASTER_BUS, &children, &mut state, &mut order)?;
    // A disconnected cycle is not reachable from master; visit the remaining names to catch it.
    for bus in buses {
        if !state.contains_key(&bus.name) {
            visit(&bus.name, &children, &mut state, &mut order)?;
        }
    }
    Ok(order)
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

/// Render a session offline and return the complete stereo mix plus a report.
pub fn render_samples(
    session: &Session,
    project_root: &Path,
    sample_rate: u32,
) -> Result<(Vec<f32>, Vec<f32>, RenderReport)> {
    let prepared = prepare(session, project_root, sample_rate)?;
    let total_frames = prepared.total_frames;
    let sample_rate_f = sample_rate as f64;

    // One summing buffer per bus plus the implicit master bus.
    let mut bus_buffers: HashMap<String, (Vec<f32>, Vec<f32>)> = HashMap::new();
    for bus in &prepared.buses {
        bus_buffers.insert(
            bus.name.clone(),
            (vec![0.0_f32; total_frames], vec![0.0_f32; total_frames]),
        );
    }
    bus_buffers.insert(
        MASTER_BUS.to_string(),
        (vec![0.0_f32; total_frames], vec![0.0_f32; total_frames]),
    );

    for track in &prepared.tracks {
        let mut track_left = vec![0.0_f32; total_frames];
        let mut track_right = vec![0.0_f32; total_frames];

        match &track.source {
            PreparedSource::Midi {
                source,
                soundfont,
                notes,
            } => {
                soundfont::render_notes(
                    source,
                    soundfont,
                    notes,
                    sample_rate,
                    total_frames,
                    &mut track_left,
                    &mut track_right,
                )
                .with_context(|| format!("rendering MIDI track `{}`", track.name))?;
            }
            PreparedSource::Audio { clips } => {
                for clip in clips {
                    let asset = &clip.asset;
                    if clip.offset_frames >= asset.frames() {
                        continue;
                    }
                    let available = asset.frames() - clip.offset_frames;
                    let frames = clip
                        .length_frames
                        .min(available)
                        .min(total_frames.saturating_sub(clip.start_frame));
                    let gain = clip.gain as f32;
                    for index in 0..frames {
                        let source_index = clip.offset_frames + index;
                        let target_index = clip.start_frame + index;
                        track_left[target_index] += asset.left[source_index] * gain;
                        track_right[target_index] += asset.right[source_index] * gain;
                    }
                }
            }
        }

        effects::process_chain(&track.fx, sample_rate, &mut track_left, &mut track_right)
            .with_context(|| format!("processing effects on track `{}`", track.name))?;
        effects::apply_gain_pan(&mut track_left, &mut track_right, track.gain, track.pan);

        let destination = bus_buffers.get_mut(&track.bus).ok_or_else(|| {
            anyhow!(
                "track `{}` routes to unknown bus `{}`",
                track.name,
                track.bus
            )
        })?;
        for index in 0..total_frames {
            destination.0[index] += track_left[index];
            destination.1[index] += track_right[index];
        }
    }

    // Children before parents: process each bus, then sum it into its parent.
    for bus_name in &prepared.bus_order {
        let bus = prepared
            .buses
            .iter()
            .find(|bus| &bus.name == bus_name)
            .ok_or_else(|| anyhow!("internal error: prepared bus `{bus_name}` is missing"))?;
        let (mut left, mut right) = bus_buffers
            .remove(bus_name)
            .ok_or_else(|| anyhow!("internal error: buffer for bus `{bus_name}` is missing"))?;
        effects::process_chain(&bus.fx, sample_rate, &mut left, &mut right)
            .with_context(|| format!("processing effects on bus `{}`", bus.name))?;
        effects::apply_gain_pan(&mut left, &mut right, bus.gain, bus.pan);

        let parent = bus_buffers.get_mut(&bus.parent).ok_or_else(|| {
            anyhow!(
                "bus `{}` routes to unknown parent `{}`",
                bus.name,
                bus.parent
            )
        })?;
        for index in 0..total_frames {
            parent.0[index] += left[index];
            parent.1[index] += right[index];
        }
    }

    let (mut master_left, mut master_right) = bus_buffers
        .remove(MASTER_BUS)
        .ok_or_else(|| anyhow!("internal error: master bus buffer is missing"))?;
    effects::process_chain(
        &prepared.master_fx,
        sample_rate,
        &mut master_left,
        &mut master_right,
    )
    .context("processing effects on the master bus")?;

    // A safety ceiling only kicks in if the mix would clip; it is a gain, not a processor.
    let mut peak_before = 0.0_f32;
    let mut last_audible = 0usize;
    const AUDIBLE_THRESHOLD: f32 = 1e-4;
    for index in 0..total_frames {
        let l = master_left[index];
        let r = master_right[index];
        if !l.is_finite() || !r.is_finite() {
            bail!(
                "render produced a non-finite sample at frame {index}; check effect parameters and SoundFont output"
            );
        }
        peak_before = peak_before.max(l.abs()).max(r.abs());
        if l.abs() > AUDIBLE_THRESHOLD || r.abs() > AUDIBLE_THRESHOLD {
            last_audible = index;
        }
    }
    const CEILING: f32 = 0.97;
    let normalized = peak_before > CEILING;
    if normalized {
        let scale = CEILING / peak_before;
        for sample in master_left.iter_mut().chain(master_right.iter_mut()) {
            *sample *= scale;
        }
    }
    let peak = if normalized { CEILING } else { peak_before };

    // Trim only excess silence after both the session span and the last audible sample.
    let span_frames = (prepared.inspection.span_seconds * sample_rate_f).ceil() as usize + 1;
    let frames = (last_audible + 1)
        .max(span_frames.min(total_frames))
        .max(1)
        .min(total_frames);
    master_left.truncate(frames);
    master_right.truncate(frames);

    let report = RenderReport {
        sample_rate,
        frames,
        seconds: frames as f64 / sample_rate_f,
        peak,
        peak_before_normalize: peak_before,
        normalized,
    };
    Ok((master_left, master_right, report))
}

/// Render and write the mix to a 16-bit stereo WAV file via hound.
pub fn render_to_wav(session: &Session, project_root: &Path, path: &Path) -> Result<RenderReport> {
    let (left, right, report) = render_samples(session, project_root, DEFAULT_SAMPLE_RATE)?;
    write_wav_stereo(path, report.sample_rate, &left, &right)
        .with_context(|| format!("failed to write WAV to {}", path.display()))?;
    Ok(report)
}
