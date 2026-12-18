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

use crate::audio::{load_audio_resampled, write_wav_stereo, DecodedAudio, DEFAULT_SAMPLE_RATE};
use crate::automation::ParamLane;
use crate::effects;
use crate::music::{
    beat_to_seconds, format_beat, AudioClip, AudioEffect, Beat, Bus, ControlEvent,
    ControlEventKind, MidiClip, NoteEvent, ParamEvent, ParamEventKind, ParamTarget, Session,
    SoundFontSource, SoundSource, TimedControl, TimedControlKind, TimedNote, TrackKind, MASTER_BUS,
};
use crate::soundfont::{self, RELEASE_TAIL_SECONDS};
use crate::source::SourceLocation;
use crate::vst::{self, VstInstrument, VstNoteExpressionInfo, VstParameterInfo};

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
    pub controls: usize,
    pub dropped_controls: usize,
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
    pub automation_events: usize,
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

type FxAutomation = Vec<HashMap<String, ParamLane>>;

struct PreparedSession {
    total_frames: usize,
    tempo: f64,
    master_fx: Vec<AudioEffect>,
    master_fx_automation: FxAutomation,
    bus_order: Vec<String>,
    buses: Vec<PreparedBus>,
    tracks: Vec<PreparedTrack>,
    inspection: Inspection,
}

struct PreparedBus {
    name: String,
    parent: String,
    fx: Vec<AudioEffect>,
    fx_automation: FxAutomation,
    gain: f64,
    pan: f64,
    gain_lane: Option<ParamLane>,
    pan_lane: Option<ParamLane>,
}

struct PreparedTrack {
    name: String,
    bus: String,
    fx: Vec<AudioEffect>,
    fx_automation: FxAutomation,
    gain: f64,
    pan: f64,
    gain_lane: Option<ParamLane>,
    pan_lane: Option<ParamLane>,
    source: PreparedSource,
}

enum PreparedSource {
    MidiSoundFont {
        source: SoundFontSource,
        soundfont: Arc<SoundFont>,
        notes: Vec<TimedNote>,
        controls: Vec<TimedControl>,
    },
    MidiVst {
        instrument: VstInstrument,
        notes: Vec<TimedNote>,
        controls: Vec<TimedControl>,
        param_lanes: Vec<(u32, ParamLane)>,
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

fn source_suffix(source: &Option<SourceLocation>, project_root: &Path) -> String {
    source
        .as_ref()
        .map(|location| location.suffix(project_root))
        .unwrap_or_default()
}

fn asset_context(project_root: &Path, relative: &str, resolved: &Path) -> String {
    format!(
        "`{relative}` (resolved to {}; project root {})",
        resolved.display(),
        project_root.display()
    )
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
    let session_at = source_suffix(&session.source, project_root);
    ensure!(
        session.tempo.is_finite() && (20.0..=400.0).contains(&session.tempo),
        "session tempo must be in 20..=400 BPM, got {}{session_at}",
        session.tempo
    );

    // --- buses -------------------------------------------------------------
    let mut bus_map: BTreeMap<String, &Bus> = BTreeMap::new();
    for bus in &session.buses {
        let at = source_suffix(&bus.source, project_root);
        crate::music::validate_bus_or_track_name(&bus.name, "bus")
            .map_err(|m| anyhow!("{m}{at}"))?;
        ensure!(
            bus.parent == MASTER_BUS || !bus.parent.is_empty(),
            "bus `{}`{at} has an empty parent",
            bus.name
        );
        validate_strip(bus.gain, bus.pan, &format!("bus `{}`{at}", bus.name))?;
        validate_effects(&bus.fx, sample_rate, &format!("bus `{}`{at}", bus.name))?;
        if bus_map.insert(bus.name.clone(), bus).is_some() {
            bail!("duplicate bus `{}`{at}", bus.name);
        }
    }
    for bus in &session.buses {
        let at = source_suffix(&bus.source, project_root);
        ensure!(
            bus.parent == MASTER_BUS || bus_map.contains_key(&bus.parent),
            "bus `{}`{at} routes to unknown parent `{}` (expected `{MASTER_BUS}` or one of: {})",
            bus.name,
            bus.parent,
            bus_names_preview(&bus_map)
        );
    }
    validate_effects(
        &session.master_fx,
        sample_rate,
        &format!("master bus{session_at}"),
    )?;
    let bus_order = bus_processing_order(&session.buses)?;

    // --- tracks: names, routing, strip settings ---------------------------
    let mut track_names: BTreeMap<String, ()> = BTreeMap::new();
    for track in &session.tracks {
        let at = source_suffix(&track.source, project_root);
        crate::music::validate_bus_or_track_name(&track.name, "track")
            .map_err(|m| anyhow!("{m}{at}"))?;
        ensure!(
            track.bus == MASTER_BUS || bus_map.contains_key(&track.bus),
            "track `{}`{at} routes to unknown bus `{}` (expected `{MASTER_BUS}` or one of: {})",
            track.name,
            track.bus,
            bus_names_preview(&bus_map)
        );
        validate_strip(
            track.gain,
            track.pan,
            &format!("track `{}`{at}", track.name),
        )?;
        validate_effects(
            &track.fx,
            sample_rate,
            &format!("track `{}`{at}", track.name),
        )?;
        if track_names.insert(track.name.clone(), ()).is_some() {
            bail!("duplicate track `{}`{at}", track.name);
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
    let mut vst_param_tables: HashMap<String, Vec<VstParameterInfo>> = HashMap::new();

    for track in &session.tracks {
        match &track.kind {
            TrackKind::Midi { source, clips } => {
                let track_at = source_suffix(&track.source, project_root);
                let is_vst_source = matches!(source, SoundSource::Vst(_));
                let ordered = ordered_midi_clips(clips, &track.name, &track.source, project_root)?;
                for clip in &ordered {
                    midi_beats = midi_beats.max(clip.end());
                }

                let mut notes: Vec<TimedNote> = Vec::new();
                let mut controls: Vec<TimedControl> = Vec::new();
                let mut dropped_notes = 0usize;
                let mut trimmed_notes = 0usize;
                let mut dropped_controls = 0usize;
                for clip in &ordered {
                    let mut clip_at = source_suffix(&clip.source, project_root);
                    if clip_at.is_empty() {
                        clip_at = track_at.clone();
                    }
                    for event in &clip.pattern.events {
                        validate_note_event(event, &track.name)
                            .map_err(|error| anyhow!("{error}{clip_at}"))?;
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
                    for control in &clip.pattern.controls {
                        validate_control_event(control, &track.name)
                            .map_err(|error| anyhow!("{error}{clip_at}"))?;
                        if matches!(&control.kind, ControlEventKind::NoteExpression { .. })
                            && !is_vst_source
                        {
                            bail!(
                                "track `{}`{track_at} clip{clip_at} contains a note-expression event, but note-expression is only supported by VST3 instrument tracks",
                                track.name
                            );
                        }
                        // A control exactly at the clip end is kept: it is useful for lifting a
                        // pedal at the final barline. Controls past the clip are dropped.
                        if control.at > clip.length {
                            dropped_controls += 1;
                            continue;
                        }
                        let frame = beat_to_frame(clip.at + control.at, session.tempo, sample_rate);
                        let kind = match &control.kind {
                            ControlEventKind::ControlChange { controller, value } => {
                                TimedControlKind::ControlChange {
                                    controller: *controller,
                                    value: *value,
                                }
                            }
                            ControlEventKind::PitchBend { amount } => TimedControlKind::PitchBend {
                                value: TimedControlKind::pitch_bend_from_normalized(*amount),
                            },
                            ControlEventKind::ChannelAftertouch { pressure } => {
                                TimedControlKind::ChannelAftertouch {
                                    pressure: *pressure,
                                }
                            }
                            ControlEventKind::PolyAftertouch { pitch, pressure } => {
                                TimedControlKind::PolyAftertouch {
                                    pitch: *pitch,
                                    pressure: *pressure,
                                }
                            }
                            ControlEventKind::NoteExpression { pitch, kind, value } => {
                                TimedControlKind::NoteExpression {
                                    pitch: *pitch,
                                    kind: *kind,
                                    value: *value,
                                }
                            }
                        };
                        controls.push(TimedControl { frame, kind });
                    }
                }

                let note_count = notes.len();
                let control_count = controls.len();
                ensure_pedal_release(&mut controls, &notes);
                let (prepared_source, source_summary) = match source {
                    SoundSource::SoundFont(sf_source) => {
                        let sf_at = source_suffix(&sf_source.source, project_root);
                        ensure!(
                            !sf_source.path.trim().is_empty(),
                            "track `{}`{track_at} has an empty SoundFont path{sf_at}",
                            track.name
                        );
                        ensure!(
                            (0..=128).contains(&sf_source.bank),
                            "track `{}`{track_at} SoundFont bank must be in 0..=128, got {}{sf_at}",
                            track.name,
                            sf_source.bank
                        );
                        ensure!(
                            (0..=127).contains(&sf_source.program),
                            "track `{}`{track_at} SoundFont program must be in 0..=127, got {}{sf_at}",
                            track.name,
                            sf_source.program
                        );
                        ensure!(
                            sf_source.gain.is_finite() && (0.0..=2.0).contains(&sf_source.gain),
                            "track `{}`{track_at} SoundFont gain must be in 0..=2, got {}{sf_at}",
                            track.name,
                            sf_source.gain
                        );

                        let resolved = resolve_asset(project_root, &sf_source.path);
                        let soundfont = load_or_cached_soundfont(&mut soundfont_cache, &resolved)
                            .with_context(|| {
                            format!(
                                "track `{}`{track_at} SoundFont descriptor{sf_at} asset {}",
                                track.name,
                                asset_context(project_root, &sf_source.path, &resolved)
                            )
                        })?;
                        let preset_name =
                            soundfont::preset_name(&soundfont, sf_source.bank, sf_source.program)
                                .with_context(|| {
                                format!(
                                "track `{}`{track_at} uses SoundFont descriptor{sf_at} asset {}",
                                track.name,
                                asset_context(project_root, &sf_source.path, &resolved)
                            )
                            })?;
                        let aftertouch_count = controls
                            .iter()
                            .filter(|control| {
                                matches!(
                                    control.kind,
                                    TimedControlKind::ChannelAftertouch { .. }
                                        | TimedControlKind::PolyAftertouch { .. }
                                )
                            })
                            .count();
                        if aftertouch_count > 0 {
                            warnings.push(format!(
                                "SoundFont track `{}`{track_at}: {aftertouch_count} channel/poly aftertouch event(s) are ignored by the rustysynth backend (CC and pitch bend are supported)",
                                track.name
                            ));
                        }
                        let source_summary = format!(
                            "soundfont(\"{}\", bank {}:program {} \"{}\", gain {:.2})",
                            sf_source.path,
                            sf_source.bank,
                            sf_source.program,
                            preset_name,
                            sf_source.gain
                        );
                        (
                            PreparedSource::MidiSoundFont {
                                source: sf_source.clone(),
                                soundfont,
                                notes,
                                controls,
                            },
                            source_summary,
                        )
                    }
                    SoundSource::Vst(vst_source) => {
                        let vst_at = source_suffix(&vst_source.source, project_root);
                        ensure!(
                            !vst_source.path.trim().is_empty(),
                            "track `{}`{track_at} has an empty VST3 plugin path{vst_at}",
                            track.name
                        );
                        let resolved = resolve_asset(project_root, &vst_source.path);
                        let mut instrument =
                            VstInstrument::load(&resolved, sample_rate, session.tempo)
                                .with_context(|| {
                                    format!(
                                        "track `{}`{track_at} VST3 descriptor{vst_at} plugin {}",
                                        track.name,
                                        asset_context(project_root, &vst_source.path, &resolved)
                                    )
                                })?;
                        if let Some(preset) = &vst_source.preset {
                            ensure!(
                                !preset.trim().is_empty(),
                                "track `{}`{track_at} has an empty VST3 preset path{vst_at}",
                                track.name
                            );
                            let resolved_preset = resolve_asset(project_root, preset);
                            ensure!(
                                resolved_preset.is_file(),
                                "track `{}`{track_at} VST3 descriptor{vst_at} preset {} does not exist",
                                track.name,
                                asset_context(project_root, preset, &resolved_preset)
                            );
                            instrument.load_preset(&resolved_preset).with_context(|| {
                                format!(
                                    "track `{}`{track_at} VST3 descriptor{vst_at} preset {}",
                                    track.name,
                                    asset_context(project_root, preset, &resolved_preset)
                                )
                            })?;
                        }
                        let mut assigned_ids: HashMap<u32, String> = HashMap::new();
                        for (index, assignment) in vst_source.params.iter().enumerate() {
                            let id = instrument
                                .resolve_parameter(&assignment.param)
                                .with_context(|| {
                                    format!(
                                        "track `{}`{track_at} VST source parameter[{index}]{vst_at}",
                                        track.name
                                    )
                                })?;
                            if let Some(previous) = assigned_ids.get(&id) {
                                bail!(
                                    "track `{}`{track_at} VST source assigns parameter id {id} more than once ({previous} and {}){vst_at}",
                                    track.name,
                                    assignment.param.summary()
                                );
                            }
                            assigned_ids.insert(id, assignment.param.summary());
                            instrument
                                .apply_parameter_override(&assignment.param, assignment.value)
                                .with_context(|| {
                                    format!(
                                        "track `{}`{track_at} VST source parameter[{index}]{vst_at}",
                                        track.name
                                    )
                                })?;
                        }
                        instrument.reload_parameters().with_context(|| {
                            format!(
                                "track `{}`{track_at} VST parameter refresh{vst_at}",
                                track.name
                            )
                        })?;
                        validate_vst_note_expressions(
                            &instrument,
                            &notes,
                            &controls,
                            &track.name,
                            &track_at,
                            &vst_at,
                        )?;
                        let info = instrument.info().clone();
                        let vendor = if info.vendor.trim().is_empty() {
                            "unknown vendor"
                        } else {
                            info.vendor.as_str()
                        };
                        let preset_detail = vst_source
                            .preset
                            .as_ref()
                            .map(|preset| format!(", preset \"{preset}\""))
                            .unwrap_or_default();
                        let source_summary = format!(
                            "vst(\"{}\", \"{}\" {} by {}, {} ch out, {} param(s){})",
                            vst_source.path,
                            info.name,
                            info.version,
                            vendor,
                            info.output_channels,
                            instrument.parameters().len(),
                            preset_detail
                        );
                        vst_param_tables
                            .insert(track.name.clone(), instrument.parameters().to_vec());
                        (
                            PreparedSource::MidiVst {
                                instrument,
                                notes,
                                controls,
                                param_lanes: Vec::new(),
                            },
                            source_summary,
                        )
                    }
                };

                track_summaries.push(TrackSummary {
                    name: track.name.clone(),
                    kind: "midi",
                    clips: ordered.len(),
                    notes: note_count,
                    dropped_notes,
                    trimmed_notes,
                    controls: control_count,
                    dropped_controls,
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
                    fx_automation: Vec::new(),
                    gain: track.gain,
                    pan: track.pan,
                    gain_lane: None,
                    pan_lane: None,
                    source: prepared_source,
                });
            }

            TrackKind::Audio { clips } => {
                let track_at = source_suffix(&track.source, project_root);
                let ordered = ordered_audio_clips(clips, &track.name, &track.source, project_root)?;
                let mut prepared_clips = Vec::new();
                for clip in &ordered {
                    let mut clip_at = source_suffix(&clip.source_location, project_root);
                    if clip_at.is_empty() {
                        clip_at = track_at.clone();
                    }
                    audio_end_seconds = audio_end_seconds.max(clip.end_seconds());
                    ensure!(
                        clip.offset_seconds.is_finite() && clip.offset_seconds >= 0.0,
                        "audio track `{}` clip{clip_at} has an invalid offset {} seconds",
                        track.name,
                        clip.offset_seconds
                    );
                    ensure!(
                        clip.gain.is_finite() && (0.0..=4.0).contains(&clip.gain),
                        "audio track `{}` clip{clip_at} has gain {} outside 0..=4",
                        track.name,
                        clip.gain
                    );
                    let resolved = resolve_asset(project_root, &clip.source);
                    let asset = load_or_cached_audio(&mut audio_cache, &resolved, sample_rate)
                        .with_context(|| {
                            format!(
                                "audio track `{}`{track_at} clip{clip_at} asset {}",
                                track.name,
                                asset_context(project_root, &clip.source, &resolved)
                            )
                        })?;

                    let start_frame =
                        (clip.at_seconds * sample_rate as f64).round().max(0.0) as usize;
                    let length_frames =
                        ((clip.length_seconds * sample_rate as f64).round().max(1.0)) as usize;
                    let offset_frames =
                        (clip.offset_seconds * sample_rate as f64).round().max(0.0) as usize;

                    if offset_frames >= asset.frames() {
                        warnings.push(format!(
                            "audio track `{}`{track_at} clip{clip_at} at {:.3}s: offset {:.3}s is past the end of `{}`; the clip is silent",
                            track.name,
                            clip.at_seconds,
                            clip.offset_seconds,
                            clip.source
                        ));
                    } else if offset_frames + length_frames > asset.frames() {
                        warnings.push(format!(
                            "audio track `{}`{track_at} clip{clip_at} at {:.3}s: `{}` ends before the clip does; its trailing part is silence",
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
                    controls: 0,
                    dropped_controls: 0,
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
                    fx_automation: Vec::new(),
                    gain: track.gain,
                    pan: track.pan,
                    gain_lane: None,
                    pan_lane: None,
                    source: PreparedSource::Audio {
                        clips: prepared_clips,
                    },
                });
            }
        }
    }

    // Automation is prepared after sources load so VST parameter targets can be validated
    // against the real plugin's parameter table (stable IDs, unique names, automatability).
    let automation = prepare_automation(
        &session.automation,
        session,
        &track_names,
        &bus_map,
        &vst_param_tables,
        project_root,
    )?;
    for track in &mut prepared_tracks {
        track.fx_automation =
            fx_chain_automation(&automation, track.fx.len(), |target| match target {
                ParamTarget::TrackFx { name, index, param } if name == &track.name => {
                    Some((*index, param.clone()))
                }
                _ => None,
            });
        track.gain_lane = automation
            .get(&ParamTarget::TrackGain(track.name.clone()))
            .cloned();
        track.pan_lane = automation
            .get(&ParamTarget::TrackPan(track.name.clone()))
            .cloned();
        if let PreparedSource::MidiVst {
            instrument,
            param_lanes,
            ..
        } = &mut track.source
        {
            let mut lanes = Vec::new();
            for (target, lane) in &automation {
                if let ParamTarget::TrackSourceParam { name, param } = target {
                    if name == &track.name {
                        let id = instrument.resolve_parameter(param).with_context(|| {
                            format!("validating automation for track `{}`", track.name)
                        })?;
                        lanes.push((id, lane.clone()));
                    }
                }
            }
            lanes.sort_by_key(|(id, _)| *id);
            *param_lanes = lanes;
        }
    }

    // --- tails and total render length ------------------------------------
    let master_fx_tail: f64 = session
        .master_fx
        .iter()
        .map(AudioEffect::tail_seconds)
        .sum();
    let mut max_tail = 0.0_f64;
    let mut max_vst_latency_seconds = 0.0_f64;

    for track in &prepared_tracks {
        if let PreparedSource::MidiVst { instrument, .. } = &track.source {
            max_vst_latency_seconds = max_vst_latency_seconds
                .max(instrument.latency_samples() as f64 / sample_rate as f64);
        }
        let (has_content, source_tail) = match &track.source {
            PreparedSource::MidiSoundFont { notes, .. } => {
                let non_empty = !notes.is_empty();
                (
                    non_empty,
                    if non_empty { RELEASE_TAIL_SECONDS } else { 0.0 },
                )
            }
            PreparedSource::MidiVst {
                notes, instrument, ..
            } => {
                let non_empty = !notes.is_empty();
                (
                    non_empty,
                    if non_empty {
                        instrument.tail_seconds()
                    } else {
                        0.0
                    },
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
        render_seconds.is_finite()
            && render_seconds + max_vst_latency_seconds <= MAX_RENDER_SECONDS,
        "render would last {:.1} s (including up to {:.2} s of VST latency), exceeding the prototype limit of {:.0} s",
        render_seconds,
        max_vst_latency_seconds,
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
        automation_events: session.automation.len(),
        warnings,
    };

    let master_fx_automation = fx_chain_automation(
        &automation,
        session.master_fx.len(),
        |target| match target {
            ParamTarget::MasterFx { index, param } => Some((*index, param.clone())),
            _ => None,
        },
    );
    Ok(PreparedSession {
        total_frames,
        tempo: session.tempo,
        master_fx: session.master_fx.clone(),
        master_fx_automation,
        bus_order,
        buses: session
            .buses
            .iter()
            .map(|bus| PreparedBus {
                name: bus.name.clone(),
                parent: bus.parent.clone(),
                fx: bus.fx.clone(),
                fx_automation: fx_chain_automation(
                    &automation,
                    bus.fx.len(),
                    |target| match target {
                        ParamTarget::BusFx { name, index, param } if name == &bus.name => {
                            Some((*index, param.clone()))
                        }
                        _ => None,
                    },
                ),
                gain: bus.gain,
                pan: bus.pan,
                gain_lane: automation
                    .get(&ParamTarget::BusGain(bus.name.clone()))
                    .cloned(),
                pan_lane: automation
                    .get(&ParamTarget::BusPan(bus.name.clone()))
                    .cloned(),
            })
            .collect(),
        tracks: prepared_tracks,
        inspection,
    })
}

fn fx_chain_automation(
    automation: &HashMap<ParamTarget, ParamLane>,
    effect_count: usize,
    select: impl Fn(&ParamTarget) -> Option<(usize, String)>,
) -> FxAutomation {
    let mut chains = vec![HashMap::new(); effect_count];
    for (target, lane) in automation {
        if let Some((index, param)) = select(target) {
            if let Some(chain) = chains.get_mut(index) {
                chain.insert(param, lane.clone());
            }
        }
    }
    chains
}

fn effect_param_range(effect: &AudioEffect, param: &str, context: &str) -> Result<(f64, f64)> {
    let spec = effect.parameter_spec(param).ok_or_else(|| {
        let names: Vec<&str> = effect
            .parameter_specs()
            .iter()
            .map(|spec| spec.name)
            .collect();
        anyhow!(
            "{context}: unknown parameter `{param}` for {} (available: {})",
            effect.summary(),
            names.join(", ")
        )
    })?;
    ensure!(
        spec.automatable,
        "{context}: parameter `{param}` of {} is not automatable yet",
        effect.summary()
    );
    Ok((spec.min, spec.max))
}

fn prepare_automation(
    events: &[ParamEvent],
    session: &Session,
    track_names: &BTreeMap<String, ()>,
    bus_map: &BTreeMap<String, &Bus>,
    vst_param_tables: &HashMap<String, Vec<VstParameterInfo>>,
    project_root: &Path,
) -> Result<HashMap<ParamTarget, ParamLane>> {
    let track_map: BTreeMap<&str, &crate::music::Track> = session
        .tracks
        .iter()
        .map(|track| (track.name.as_str(), track))
        .collect();
    let session_at = source_suffix(&session.source, project_root);
    let mut grouped: HashMap<ParamTarget, Vec<ParamEvent>> = HashMap::new();
    for (index, event) in events.iter().enumerate() {
        let context = format!(
            "automation[{index}] ({}){session_at}",
            event.target.summary()
        );
        let range: Option<(f64, f64)> = match &event.target {
            ParamTarget::TrackGain(name) | ParamTarget::TrackPan(name) => {
                ensure!(
                    track_names.contains_key(name),
                    "{context}: unknown track `{name}`"
                );
                event.target.value_range()
            }
            ParamTarget::BusGain(name) | ParamTarget::BusPan(name) => {
                ensure!(
                    bus_map.contains_key(name),
                    "{context}: unknown bus `{name}`"
                );
                event.target.value_range()
            }
            ParamTarget::TrackFx {
                name,
                index: fx_index,
                param,
            } => {
                let track = track_map
                    .get(name.as_str())
                    .ok_or_else(|| anyhow!("{context}: unknown track `{name}`"))?;
                let effect = track.fx.get(*fx_index).ok_or_else(|| {
                    anyhow!(
                        "{context}: track `{name}` has no effect at index {fx_index} ({} effect(s))",
                        track.fx.len()
                    )
                })?;
                Some(effect_param_range(effect, param, &context)?)
            }
            ParamTarget::BusFx {
                name,
                index: fx_index,
                param,
            } => {
                let bus = bus_map
                    .get(name)
                    .ok_or_else(|| anyhow!("{context}: unknown bus `{name}`"))?;
                let effect = bus.fx.get(*fx_index).ok_or_else(|| {
                    anyhow!(
                        "{context}: bus `{name}` has no effect at index {fx_index} ({} effect(s))",
                        bus.fx.len()
                    )
                })?;
                Some(effect_param_range(effect, param, &context)?)
            }
            ParamTarget::MasterFx {
                index: fx_index,
                param,
            } => {
                let effect = session.master_fx.get(*fx_index).ok_or_else(|| {
                    anyhow!(
                        "{context}: master has no effect at index {fx_index} ({} effect(s))",
                        session.master_fx.len()
                    )
                })?;
                Some(effect_param_range(effect, param, &context)?)
            }
            ParamTarget::TrackSourceParam { name, param } => {
                ensure!(
                    track_names.contains_key(name),
                    "{context}: unknown track `{name}`"
                );
                let parameters = vst_param_tables.get(name).ok_or_else(|| {
                    anyhow!(
                        "{context}: track `{name}` is not a VST instrument track; source parameters only exist on VST tracks"
                    )
                })?;
                let id = vst::resolve_parameter_ref(parameters, param)
                    .map_err(|error| anyhow!("{context}: {error}"))?;
                let parameter = parameters
                    .iter()
                    .find(|parameter| parameter.id == id)
                    .expect("resolved VST parameter id must exist in its table");
                ensure!(
                    parameter.automatable && !parameter.read_only,
                    "{context}: VST parameter {} is not automatable (read-only or not flagged automatable by the plugin)",
                    vst::parameter_label(parameter)
                );
                event.target.value_range()
            }
        };
        let check_value = |value: f64, label: &str| -> Result<()> {
            ensure!(
                value.is_finite(),
                "{context}: {label} value must be finite, got {value}"
            );
            if let Some((min, max)) = range {
                ensure!(
                    (min..=max).contains(&value),
                    "{context}: {label} value must be in {min}..={max}, got {value}"
                );
            }
            Ok(())
        };
        match &event.kind {
            ParamEventKind::Step { at, value } => {
                ensure!(
                    *at >= Beat::from_integer(0),
                    "{context}: negative time {}",
                    format_beat(*at)
                );
                check_value(*value, "step")?;
            }
            ParamEventKind::Ramp {
                start,
                end,
                from,
                to,
            } => {
                ensure!(
                    *start >= Beat::from_integer(0),
                    "{context}: negative start time {}",
                    format_beat(*start)
                );
                ensure!(
                    *end > *start,
                    "{context}: ramp end {} must be greater than start {}",
                    format_beat(*end),
                    format_beat(*start)
                );
                check_value(*from, "ramp start")?;
                check_value(*to, "ramp end")?;
            }
        }
        grouped
            .entry(event.target.clone())
            .or_default()
            .push(event.clone());
    }

    let mut lanes = HashMap::new();
    for (target, mut lane_events) in grouped {
        lane_events.sort_by(|left, right| {
            left.start()
                .cmp(&right.start())
                .then(left.end().cmp(&right.end()))
        });
        for pair in lane_events.windows(2) {
            let (previous, next) = (&pair[0], &pair[1]);
            ensure!(
                next.start() > previous.start() && next.start() >= previous.end(),
                "automation for {} has overlapping or duplicate events around beat {}",
                target.summary(),
                format_beat(next.start())
            );
        }
        lanes.insert(target, ParamLane::from_events(&lane_events));
    }
    Ok(lanes)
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
    let asset = Rc::new(load_audio_resampled(path, sample_rate)?);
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

fn validate_control_event(event: &ControlEvent, track: &str) -> Result<()> {
    ensure!(
        event.at >= crate::music::Beat::from_integer(0),
        "track `{track}` contains a control event with a negative beat"
    );
    match &event.kind {
        ControlEventKind::ControlChange { controller, value } => {
            ensure!(
                *controller <= 127,
                "track `{track}` contains a control event with controller {controller} outside MIDI 0..=127"
            );
            ensure!(
                *value <= 127,
                "track `{track}` contains a control event with value {value} outside MIDI 0..=127"
            );
        }
        ControlEventKind::PitchBend { amount } => {
            ensure!(
                amount.is_finite() && (-1.0..=1.0).contains(amount),
                "track `{track}` contains a pitch-bend event with amount {amount} outside -1..=1"
            );
        }
        ControlEventKind::ChannelAftertouch { pressure } => {
            ensure!(
                *pressure <= 127,
                "track `{track}` contains a channel-aftertouch event with pressure {pressure} outside 0..=127"
            );
        }
        ControlEventKind::PolyAftertouch { pitch, pressure } => {
            ensure!(
                (0..=127).contains(pitch),
                "track `{track}` contains a poly-aftertouch event with pitch {pitch} outside MIDI 0..=127"
            );
            ensure!(
                *pressure <= 127,
                "track `{track}` contains a poly-aftertouch event with pressure {pressure} outside 0..=127"
            );
        }
        ControlEventKind::NoteExpression { pitch, kind, value } => {
            ensure!(
                (0..=127).contains(pitch),
                "track `{track}` contains a note-expression event with pitch {pitch} outside MIDI 0..=127"
            );
            ensure!(
                value.is_finite() && (0.0..=1.0).contains(value),
                "track `{track}` contains a note-expression event with value {value} outside 0..=1"
            );
            ensure!(
                *kind <= 199_999,
                "track `{track}` contains a note-expression event with unsupported type ID {kind}"
            );
        }
    }
    Ok(())
}

fn note_expression_list_preview(expressions: &[VstNoteExpressionInfo]) -> String {
    expressions
        .iter()
        .map(|expression| {
            format!(
                "{} (id {})",
                crate::music::note_expression_kind_name(expression.kind),
                expression.kind
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn validate_vst_note_expressions(
    instrument: &VstInstrument,
    notes: &[TimedNote],
    controls: &[TimedControl],
    track: &str,
    track_at: &str,
    vst_at: &str,
) -> Result<()> {
    let supported = instrument.note_expressions();
    for control in controls {
        let TimedControlKind::NoteExpression { pitch, kind, value } = &control.kind else {
            continue;
        };
        ensure!(
            !supported.is_empty(),
            "track `{track}`{track_at} uses a note-expression event{vst_at}, but VST3 plugin `{}` does not advertise any note-expression dimensions (INoteExpressionController). Available note-expression events require a plugin that implements this interface.",
            instrument.info().name
        );
        ensure!(
            supported.iter().any(|expression| expression.kind == *kind),
            "track `{track}`{track_at} uses note-expression {} (type id {kind}){vst_at}, which VST3 plugin `{}` does not advertise (available: {})",
            crate::music::note_expression_kind_name(*kind),
            instrument.info().name,
            note_expression_list_preview(supported)
        );
        ensure!(
            value.is_finite() && (0.0..=1.0).contains(value),
            "track `{track}`{track_at} has a note-expression value outside 0..=1{vst_at}"
        );
        let target_exists = notes.iter().any(|note| {
            note.pitch == *pitch
                && note.start_frame <= control.frame
                && control.frame < note.end_frame
        });
        ensure!(
            target_exists,
            "track `{track}`{track_at} note-expression for pitch {pitch} at frame {} has no active note of that pitch (note-expression targets a sounding note){vst_at}",
            control.frame
        );
    }
    Ok(())
}

/// If a track's pedal is still down after its last event, lift it at the final note/control
/// frame so sustained voices release and their tails can ring out instead of being cut at
/// the end of the render buffer.
fn ensure_pedal_release(controls: &mut Vec<TimedControl>, notes: &[TimedNote]) {
    if notes.is_empty() {
        return;
    }
    let mut order: Vec<usize> = (0..controls.len()).collect();
    order.sort_by_key(|&index| (controls[index].frame, index));
    let mut sustain_on = false;
    for index in order {
        if let TimedControlKind::ControlChange {
            controller: 64,
            value,
        } = controls[index].kind
        {
            sustain_on = value >= 64;
        }
    }
    if !sustain_on {
        return;
    }
    let last_note_end = notes.iter().map(|note| note.end_frame).max().unwrap_or(0);
    let last_control = controls
        .iter()
        .map(|control| control.frame)
        .max()
        .unwrap_or(0);
    controls.push(TimedControl {
        frame: last_note_end.max(last_control),
        kind: TimedControlKind::ControlChange {
            controller: 64,
            value: 0,
        },
    });
}

fn ordered_midi_clips<'a>(
    clips: &'a [MidiClip],
    track: &str,
    track_source: &Option<SourceLocation>,
    project_root: &Path,
) -> Result<Vec<&'a MidiClip>> {
    let mut ordered: Vec<&MidiClip> = clips.iter().collect();
    ordered.sort_by_key(|clip| clip.at);
    let track_at = source_suffix(track_source, project_root);
    let mut previous: Option<(crate::music::Beat, crate::music::Beat, String)> = None;
    for clip in &ordered {
        let clip_at = source_suffix(&clip.source, project_root);
        ensure!(
            clip.at >= crate::music::Beat::from_integer(0),
            "MIDI track `{track}`{track_at} has a clip{clip_at} with negative start beat {}",
            format_beat(clip.at)
        );
        ensure!(
            clip.length > crate::music::Beat::from_integer(0),
            "MIDI track `{track}`{track_at} has a clip{clip_at} with non-positive length at beat {}",
            format_beat(clip.at)
        );
        if let Some((previous_start, previous_end, previous_at)) = previous {
            ensure!(
                clip.at >= previous_end,
                "clips overlap on MIDI track `{track}`{track_at}: a clip at beat {}{clip_at} overlaps the previous clip (beat {}..{}){previous_at}",
                format_beat(clip.at),
                format_beat(previous_start),
                format_beat(previous_end)
            );
        }
        previous = Some((clip.at, clip.end(), clip_at));
    }
    Ok(ordered)
}

fn ordered_audio_clips<'a>(
    clips: &'a [AudioClip],
    track: &str,
    track_source: &Option<SourceLocation>,
    project_root: &Path,
) -> Result<Vec<&'a AudioClip>> {
    let mut ordered: Vec<&AudioClip> = clips.iter().collect();
    ordered.sort_by(|left, right| left.at_seconds.total_cmp(&right.at_seconds));
    let track_at = source_suffix(track_source, project_root);
    let mut previous: Option<(f64, f64, String)> = None;
    for clip in &ordered {
        let clip_at = source_suffix(&clip.source_location, project_root);
        ensure!(
            clip.at_seconds.is_finite() && clip.at_seconds >= 0.0,
            "audio track `{track}`{track_at} has a clip{clip_at} with invalid start time {} seconds",
            clip.at_seconds
        );
        ensure!(
            clip.length_seconds.is_finite() && clip.length_seconds > 0.0,
            "audio track `{track}`{track_at} has a clip{clip_at} with non-positive length {} seconds at {:.3}s",
            clip.length_seconds,
            clip.at_seconds
        );
        if let Some((previous_start, previous_end, previous_at)) = previous {
            const EPSILON: f64 = 1e-9;
            ensure!(
                clip.at_seconds + EPSILON >= previous_end,
                "clips overlap on audio track `{track}`{track_at}: a clip at {:.3}s{clip_at} overlaps the previous clip ({:.3}s..{:.3}s){previous_at}",
                clip.at_seconds,
                previous_start,
                previous_end
            );
        }
        previous = Some((clip.at_seconds, clip.end_seconds(), clip_at.clone()));
        ensure!(
            !clip.source.trim().is_empty(),
            "audio track `{track}`{track_at} has a clip{clip_at} with an empty asset path"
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

struct StripContext<'a> {
    gain: f64,
    pan: f64,
    gain_lane: Option<&'a ParamLane>,
    pan_lane: Option<&'a ParamLane>,
    tempo: f64,
    sample_rate: u32,
}

fn apply_strip(left: &mut [f32], right: &mut [f32], strip: StripContext<'_>) {
    if strip.gain_lane.is_none() && strip.pan_lane.is_none() {
        effects::apply_gain_pan(left, right, strip.gain, strip.pan);
        return;
    }
    for (index, (left_sample, right_sample)) in left.iter_mut().zip(right.iter_mut()).enumerate() {
        let frame_gain = strip.gain_lane.map_or(strip.gain, |lane| {
            lane.value_at_frame(index, strip.tempo, strip.sample_rate, strip.gain)
        });
        let frame_pan = strip.pan_lane.map_or(strip.pan, |lane| {
            lane.value_at_frame(index, strip.tempo, strip.sample_rate, strip.pan)
        });
        let angle = (frame_pan.clamp(-1.0, 1.0) + 1.0) * std::f64::consts::FRAC_PI_4;
        *left_sample *= (angle.cos() * frame_gain) as f32;
        *right_sample *= (angle.sin() * frame_gain) as f32;
    }
}

/// Optional output window for partial rendering. `start_seconds` is relative to session start;
/// `duration_seconds = None` renders from the start position to the natural end.
#[derive(Clone, Copy, Debug)]
pub struct RenderRange {
    pub start_seconds: f64,
    pub duration_seconds: Option<f64>,
}

/// Render a session offline and return the complete stereo mix plus a report.
pub fn render_samples(
    session: &Session,
    project_root: &Path,
    sample_rate: u32,
) -> Result<(Vec<f32>, Vec<f32>, RenderReport)> {
    render_samples_with_range(session, project_root, sample_rate, None)
}

/// Render a bounded timeline window. Processing still starts at frame zero (so effect state
/// and held notes before the window are exact); buffers stop at the window end and only the
/// requested slice is returned, making `--from/--duration` previews cheaper than full builds.
pub fn render_range(
    session: &Session,
    project_root: &Path,
    sample_rate: u32,
    range: RenderRange,
) -> Result<(Vec<f32>, Vec<f32>, RenderReport)> {
    render_samples_with_range(session, project_root, sample_rate, Some(range))
}

fn render_samples_with_range(
    session: &Session,
    project_root: &Path,
    sample_rate: u32,
    range: Option<RenderRange>,
) -> Result<(Vec<f32>, Vec<f32>, RenderReport)> {
    let mut prepared = prepare(session, project_root, sample_rate)?;
    let sample_rate_f = sample_rate as f64;
    let full_frames = prepared.total_frames;
    let (window_start, render_frames, exact_duration) = match range {
        None => (0usize, full_frames, false),
        Some(range) => {
            ensure!(
                range.start_seconds.is_finite() && range.start_seconds >= 0.0,
                "render range start must be a finite non-negative number of seconds, got {}",
                range.start_seconds
            );
            if let Some(duration) = range.duration_seconds {
                ensure!(
                    duration.is_finite() && duration > 0.0,
                    "render range duration must be a finite positive number of seconds, got {duration}"
                );
            }
            let start_frame = (range.start_seconds * sample_rate_f).round() as usize;
            ensure!(
                start_frame < full_frames,
                "render range start {:.3}s is beyond the session render length {:.3}s",
                range.start_seconds,
                full_frames as f64 / sample_rate_f
            );
            let end_frame = match range.duration_seconds {
                Some(duration) => {
                    let frames = ((duration * sample_rate_f).round() as usize).max(1);
                    start_frame.saturating_add(frames).min(full_frames)
                }
                None => full_frames,
            };
            ensure!(end_frame > start_frame, "render range is empty");
            (start_frame, end_frame, range.duration_seconds.is_some())
        }
    };
    let total_frames = render_frames;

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

    for track in &mut prepared.tracks {
        let mut track_left = vec![0.0_f32; total_frames];
        let mut track_right = vec![0.0_f32; total_frames];

        match &mut track.source {
            PreparedSource::MidiSoundFont {
                source,
                soundfont,
                notes,
                controls,
            } => {
                soundfont::render_notes(
                    source,
                    soundfont,
                    notes,
                    controls,
                    sample_rate,
                    total_frames,
                    &mut track_left,
                    &mut track_right,
                )
                .with_context(|| format!("rendering SoundFont track `{}`", track.name))?;
            }
            PreparedSource::MidiVst {
                instrument,
                notes,
                controls,
                param_lanes,
            } => {
                if !notes.is_empty() {
                    instrument
                        .render(
                            notes,
                            controls,
                            param_lanes,
                            prepared.tempo,
                            total_frames,
                            &mut track_left,
                            &mut track_right,
                        )
                        .with_context(|| format!("rendering VST3 track `{}`", track.name))?;
                }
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

        effects::process_chain_automated(
            &track.fx,
            &track.fx_automation,
            prepared.tempo,
            sample_rate,
            &mut track_left,
            &mut track_right,
        )
        .with_context(|| format!("processing effects on track `{}`", track.name))?;
        apply_strip(
            &mut track_left,
            &mut track_right,
            StripContext {
                gain: track.gain,
                pan: track.pan,
                gain_lane: track.gain_lane.as_ref(),
                pan_lane: track.pan_lane.as_ref(),
                tempo: prepared.tempo,
                sample_rate,
            },
        );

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
        effects::process_chain_automated(
            &bus.fx,
            &bus.fx_automation,
            prepared.tempo,
            sample_rate,
            &mut left,
            &mut right,
        )
        .with_context(|| format!("processing effects on bus `{}`", bus.name))?;
        apply_strip(
            &mut left,
            &mut right,
            StripContext {
                gain: bus.gain,
                pan: bus.pan,
                gain_lane: bus.gain_lane.as_ref(),
                pan_lane: bus.pan_lane.as_ref(),
                tempo: prepared.tempo,
                sample_rate,
            },
        );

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
    effects::process_chain_automated(
        &prepared.master_fx,
        &prepared.master_fx_automation,
        prepared.tempo,
        sample_rate,
        &mut master_left,
        &mut master_right,
    )
    .context("processing effects on the master bus")?;

    // Validate finite samples over everything processed, then normalize/trim the exposed
    // portion. A safety ceiling only kicks in if the output would clip; it is a gain, not a
    // processor.
    const AUDIBLE_THRESHOLD: f32 = 1e-4;
    const CEILING: f32 = 0.97;
    for index in 0..total_frames {
        let l = master_left[index];
        let r = master_right[index];
        if !l.is_finite() || !r.is_finite() {
            bail!(
                "render produced a non-finite sample at frame {index}; check effect parameters and SoundFont/VST output"
            );
        }
    }

    let (peak_before, normalized, peak, frames);
    if range.is_none() {
        let mut peak_value = 0.0_f32;
        let mut last_audible = 0usize;
        for index in 0..total_frames {
            let l = master_left[index];
            let r = master_right[index];
            peak_value = peak_value.max(l.abs()).max(r.abs());
            if l.abs() > AUDIBLE_THRESHOLD || r.abs() > AUDIBLE_THRESHOLD {
                last_audible = index;
            }
        }
        peak_before = peak_value;
        normalized = peak_before > CEILING;
        if normalized {
            let scale = CEILING / peak_before;
            for sample in master_left.iter_mut().chain(master_right.iter_mut()) {
                *sample *= scale;
            }
        }
        peak = if normalized { CEILING } else { peak_before };
        // Trim only excess silence after both the session span and the last audible sample.
        let span_frames = (prepared.inspection.span_seconds * sample_rate_f).ceil() as usize + 1;
        frames = (last_audible + 1)
            .max(span_frames.min(total_frames))
            .max(1)
            .min(total_frames);
        master_left.truncate(frames);
        master_right.truncate(frames);
    } else {
        let mut out_left = master_left[window_start..total_frames].to_vec();
        let mut out_right = master_right[window_start..total_frames].to_vec();
        let mut peak_value = 0.0_f32;
        for (l, r) in out_left.iter().zip(out_right.iter()) {
            peak_value = peak_value.max(l.abs()).max(r.abs());
        }
        peak_before = peak_value;
        normalized = peak_before > CEILING;
        if normalized {
            let scale = CEILING / peak_before;
            for sample in out_left.iter_mut().chain(out_right.iter_mut()) {
                *sample *= scale;
            }
        }
        peak = if normalized { CEILING } else { peak_before };
        if exact_duration {
            frames = out_left.len();
        } else {
            let length = out_left.len();
            let span_frames =
                (prepared.inspection.span_seconds * sample_rate_f).ceil() as usize + 1;
            let relative_span = span_frames.saturating_sub(window_start);
            let mut last_audible = 0usize;
            for index in 0..length {
                if out_left[index].abs() > AUDIBLE_THRESHOLD
                    || out_right[index].abs() > AUDIBLE_THRESHOLD
                {
                    last_audible = index;
                }
            }
            frames = (last_audible + 1)
                .max(relative_span.min(length))
                .max(1)
                .min(length);
            out_left.truncate(frames);
            out_right.truncate(frames);
        }
        master_left = out_left;
        master_right = out_right;
    }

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

/// Render a bounded timeline window and write it to a 16-bit stereo WAV file via hound.
pub fn render_range_to_wav(
    session: &Session,
    project_root: &Path,
    path: &Path,
    range: RenderRange,
) -> Result<RenderReport> {
    let (left, right, report) = render_range(session, project_root, DEFAULT_SAMPLE_RATE, range)?;
    write_wav_stereo(path, report.sample_rate, &left, &right)
        .with_context(|| format!("failed to write WAV to {}", path.display()))?;
    Ok(report)
}
