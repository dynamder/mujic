use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{anyhow, bail, ensure, Context, Result};
use rustysynth::SoundFont;

use crate::audio::{load_audio_resampled, DecodedAudio};
use crate::automation::ParamLane;
use crate::music::{
    beat_to_seconds, format_beat, AudioClip, AudioEffect, Beat, Bus, ControlEventKind, MidiClip,
    ParamTarget, Session, SoundFontSource, SoundSource, TimedControl, TimedControlKind, TimedNote,
    Track, TrackKind, VstSource, MASTER_BUS,
};
use crate::soundfont::{self, RELEASE_TAIL_SECONDS};
use crate::source::{source_suffix, SourceLocation};
use crate::vst::{VstInstrument, VstParameterInfo};

use super::automation::{fx_chain_automation, prepare_automation};
use super::util::{
    asset_context, beat_to_frame, bus_names_preview, effect_summaries, resolve_asset,
};
use super::validate::{
    ensure_pedal_release, validate_control_event, validate_effects, validate_note_event,
    validate_strip, validate_vst_note_expressions,
};
use super::{BusSummary, Inspection, TrackSummary, MAX_RENDER_SECONDS};

const SAMPLE_RATE_RANGE: std::ops::RangeInclusive<u32> = 16_000..=192_000;

pub(super) type FxAutomation = Vec<HashMap<String, ParamLane>>;

pub(super) struct PreparedSession {
    pub(super) total_frames: usize,
    pub(super) tempo: f64,
    pub(super) master_fx: Vec<AudioEffect>,
    pub(super) master_fx_automation: FxAutomation,
    pub(super) bus_order: Vec<String>,
    pub(super) buses: Vec<PreparedBus>,
    pub(super) tracks: Vec<PreparedTrack>,
    pub(super) inspection: Inspection,
}

pub(super) struct PreparedBus {
    pub(super) name: String,
    pub(super) parent: String,
    pub(super) fx: Vec<AudioEffect>,
    pub(super) fx_automation: FxAutomation,
    pub(super) gain: f64,
    pub(super) pan: f64,
    pub(super) gain_lane: Option<ParamLane>,
    pub(super) pan_lane: Option<ParamLane>,
}

pub(super) struct PreparedTrack {
    pub(super) name: String,
    pub(super) bus: String,
    pub(super) fx: Vec<AudioEffect>,
    pub(super) fx_automation: FxAutomation,
    pub(super) gain: f64,
    pub(super) pan: f64,
    pub(super) gain_lane: Option<ParamLane>,
    pub(super) pan_lane: Option<ParamLane>,
    pub(super) source: PreparedSource,
}

pub(super) enum PreparedSource {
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

pub(super) struct PreparedAudioClip {
    pub(super) start_frame: usize,
    pub(super) length_frames: usize,
    pub(super) offset_frames: usize,
    pub(super) gain: f64,
    pub(super) asset: Rc<DecodedAudio>,
}

struct MidiTimeline {
    notes: Vec<TimedNote>,
    controls: Vec<TimedControl>,
    note_count: usize,
    control_count: usize,
    dropped_notes: usize,
    trimmed_notes: usize,
    dropped_controls: usize,
}

struct PrepareContext<'a> {
    project_root: &'a Path,
    sample_rate: u32,
    tempo: f64,
    soundfont_cache: HashMap<PathBuf, Arc<SoundFont>>,
    audio_cache: HashMap<PathBuf, Rc<DecodedAudio>>,
    vst_param_tables: HashMap<String, Vec<VstParameterInfo>>,
    warnings: Vec<String>,
}

impl<'a> PrepareContext<'a> {
    fn new(project_root: &'a Path, sample_rate: u32, tempo: f64) -> Self {
        Self {
            project_root,
            sample_rate,
            tempo,
            soundfont_cache: HashMap::new(),
            audio_cache: HashMap::new(),
            vst_param_tables: HashMap::new(),
            warnings: Vec::new(),
        }
    }

    fn load_soundfont(&mut self, path: &Path) -> Result<Arc<SoundFont>> {
        if let Some(soundfont) = self.soundfont_cache.get(path) {
            return Ok(soundfont.clone());
        }
        let soundfont = soundfont::load_soundfont(path)?;
        self.soundfont_cache
            .insert(path.to_path_buf(), soundfont.clone());
        Ok(soundfont)
    }

    fn load_audio(&mut self, path: &Path) -> Result<Rc<DecodedAudio>> {
        if let Some(asset) = self.audio_cache.get(path) {
            return Ok(asset.clone());
        }
        let asset = Rc::new(load_audio_resampled(path, self.sample_rate)?);
        self.audio_cache.insert(path.to_path_buf(), asset.clone());
        Ok(asset)
    }

    fn prepare_midi_track(
        &mut self,
        track: &Track,
        source: &SoundSource,
        clips: &[MidiClip],
    ) -> Result<(PreparedTrack, TrackSummary, Beat)> {
        let track_at = source_suffix(&track.source, self.project_root);
        let is_vst_source = matches!(source, SoundSource::Vst(_));
        let ordered = ordered_midi_clips(clips, &track.name, &track.source, self.project_root)?;
        let mut midi_end = Beat::from_integer(0);
        for clip in &ordered {
            midi_end = midi_end.max(clip.end());
        }

        let MidiTimeline {
            notes,
            mut controls,
            note_count,
            control_count,
            dropped_notes,
            trimmed_notes,
            dropped_controls,
        } = self.flatten_midi_timeline(track, &ordered, is_vst_source)?;
        ensure_pedal_release(&mut controls, &notes);

        let (prepared_source, source_summary) = match source {
            SoundSource::SoundFont(sf_source) => {
                self.prepare_soundfont_source(track, &track_at, sf_source, notes, controls)?
            }
            SoundSource::Vst(vst_source) => {
                self.prepare_vst_source(track, &track_at, vst_source, notes, controls)?
            }
        };
        let summary = TrackSummary {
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
        };
        let prepared = PreparedTrack {
            name: track.name.clone(),
            bus: track.bus.clone(),
            fx: track.fx.clone(),
            fx_automation: Vec::new(),
            gain: track.gain,
            pan: track.pan,
            gain_lane: None,
            pan_lane: None,
            source: prepared_source,
        };
        Ok((prepared, summary, midi_end))
    }

    fn flatten_midi_timeline(
        &self,
        track: &Track,
        ordered: &[&MidiClip],
        is_vst_source: bool,
    ) -> Result<MidiTimeline> {
        let track_at = source_suffix(&track.source, self.project_root);
        let mut notes: Vec<TimedNote> = Vec::new();
        let mut controls: Vec<TimedControl> = Vec::new();
        let mut dropped_notes = 0usize;
        let mut trimmed_notes = 0usize;
        let mut dropped_controls = 0usize;
        for clip in ordered {
            let mut clip_at = source_suffix(&clip.source, self.project_root);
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
                let start_frame = beat_to_frame(start_beat, self.tempo, self.sample_rate);
                let mut end_frame = beat_to_frame(end_beat, self.tempo, self.sample_rate);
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
                let frame = beat_to_frame(clip.at + control.at, self.tempo, self.sample_rate);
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
        Ok(MidiTimeline {
            notes,
            controls,
            note_count,
            control_count,
            dropped_notes,
            trimmed_notes,
            dropped_controls,
        })
    }

    fn prepare_soundfont_source(
        &mut self,
        track: &Track,
        track_at: &str,
        sf_source: &SoundFontSource,
        notes: Vec<TimedNote>,
        controls: Vec<TimedControl>,
    ) -> Result<(PreparedSource, String)> {
        let sf_at = source_suffix(&sf_source.source, self.project_root);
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

        let project_root = self.project_root;
        let resolved = resolve_asset(project_root, &sf_source.path);
        let soundfont = self.load_soundfont(&resolved).with_context(|| {
            format!(
                "track `{}`{track_at} SoundFont descriptor{sf_at} asset {}",
                track.name,
                asset_context(project_root, &sf_source.path, &resolved)
            )
        })?;
        let preset_name = soundfont::preset_name(&soundfont, sf_source.bank, sf_source.program)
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
            self.warnings.push(format!(
                "SoundFont track `{}`{track_at}: {aftertouch_count} channel/poly aftertouch event(s) are ignored by the rustysynth backend (CC and pitch bend are supported)",
                track.name
            ));
        }
        let source_summary = format!(
            "soundfont(\"{}\", bank {}:program {} \"{}\", gain {:.2})",
            sf_source.path, sf_source.bank, sf_source.program, preset_name, sf_source.gain
        );
        Ok((
            PreparedSource::MidiSoundFont {
                source: sf_source.clone(),
                soundfont,
                notes,
                controls,
            },
            source_summary,
        ))
    }

    fn prepare_vst_source(
        &mut self,
        track: &Track,
        track_at: &str,
        vst_source: &VstSource,
        notes: Vec<TimedNote>,
        controls: Vec<TimedControl>,
    ) -> Result<(PreparedSource, String)> {
        let project_root = self.project_root;
        let sample_rate = self.sample_rate;
        let tempo = self.tempo;
        let vst_at = source_suffix(&vst_source.source, project_root);
        ensure!(
            !vst_source.path.trim().is_empty(),
            "track `{}`{track_at} has an empty VST3 plugin path{vst_at}",
            track.name
        );
        let resolved = resolve_asset(project_root, &vst_source.path);
        let mut instrument =
            VstInstrument::load(&resolved, sample_rate, tempo).with_context(|| {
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
            track_at,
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
        self.vst_param_tables
            .insert(track.name.clone(), instrument.parameters().to_vec());
        Ok((
            PreparedSource::MidiVst {
                instrument,
                notes,
                controls,
                param_lanes: Vec::new(),
            },
            source_summary,
        ))
    }

    fn prepare_audio_track(
        &mut self,
        track: &Track,
        clips: &[AudioClip],
    ) -> Result<(PreparedTrack, TrackSummary, f64)> {
        let project_root = self.project_root;
        let sample_rate = self.sample_rate;
        let track_at = source_suffix(&track.source, project_root);
        let ordered = ordered_audio_clips(clips, &track.name, &track.source, project_root)?;
        let mut audio_end_seconds = 0.0_f64;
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
            let asset = self.load_audio(&resolved).with_context(|| {
                format!(
                    "audio track `{}`{track_at} clip{clip_at} asset {}",
                    track.name,
                    asset_context(project_root, &clip.source, &resolved)
                )
            })?;

            let start_frame = (clip.at_seconds * sample_rate as f64).round().max(0.0) as usize;
            let length_frames =
                ((clip.length_seconds * sample_rate as f64).round().max(1.0)) as usize;
            let offset_frames =
                (clip.offset_seconds * sample_rate as f64).round().max(0.0) as usize;

            if offset_frames >= asset.frames() {
                self.warnings.push(format!(
                    "audio track `{}`{track_at} clip{clip_at} at {:.3}s: offset {:.3}s is past the end of `{}`; the clip is silent",
                    track.name,
                    clip.at_seconds,
                    clip.offset_seconds,
                    clip.source
                ));
            } else if offset_frames + length_frames > asset.frames() {
                self.warnings.push(format!(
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

        let summary = TrackSummary {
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
        };
        let prepared = PreparedTrack {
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
        };
        Ok((prepared, summary, audio_end_seconds))
    }
}

/// Validate, load assets and prepare the render graph for a session.
pub(super) fn prepare(
    session: &Session,
    project_root: &Path,
    sample_rate: u32,
) -> Result<PreparedSession> {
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

    let (bus_map, bus_order) = validate_buses_and_order(session, project_root, sample_rate)?;
    let track_names = validate_tracks(session, &bus_map, sample_rate, project_root)?;

    let mut context = PrepareContext::new(project_root, sample_rate, session.tempo);
    let mut midi_beats = Beat::from_integer(0);
    let mut audio_end_seconds = 0.0_f64;
    let mut prepared_tracks: Vec<PreparedTrack> = Vec::new();
    let mut track_summaries: Vec<TrackSummary> = Vec::new();

    for track in &session.tracks {
        let (prepared, summary, track_midi_end, track_audio_end) = match &track.kind {
            TrackKind::Midi { source, clips } => {
                let (prepared, summary, midi_end) =
                    context.prepare_midi_track(track, source, clips)?;
                (prepared, summary, midi_end, 0.0)
            }
            TrackKind::Audio { clips } => {
                let (prepared, summary, audio_end) = context.prepare_audio_track(track, clips)?;
                (prepared, summary, Beat::from_integer(0), audio_end)
            }
        };
        midi_beats = midi_beats.max(track_midi_end);
        audio_end_seconds = audio_end_seconds.max(track_audio_end);
        prepared_tracks.push(prepared);
        track_summaries.push(summary);
    }

    // Automation is prepared after sources load so VST parameter targets can be validated
    // against the real plugin's parameter table (stable IDs, unique names, automatability).
    let automation = prepare_automation(
        &session.automation,
        session,
        &track_names,
        &bus_map,
        &context.vst_param_tables,
        project_root,
    )?;
    attach_track_automation(&mut prepared_tracks, &automation)?;

    let (max_tail, max_vst_latency_seconds) =
        compute_tails(session, &prepared_tracks, &bus_map, sample_rate)?;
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
        warnings: context.warnings,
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

fn validate_buses_and_order<'a>(
    session: &'a Session,
    project_root: &Path,
    sample_rate: u32,
) -> Result<(BTreeMap<String, &'a Bus>, Vec<String>)> {
    let mut bus_map: BTreeMap<String, &Bus> = BTreeMap::new();
    for bus in &session.buses {
        let at = source_suffix(&bus.source, project_root);
        crate::music::validate_bus_or_track_name(&bus.name, "bus")
            .map_err(|message| anyhow!("{message}{at}"))?;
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
    let session_at = source_suffix(&session.source, project_root);
    validate_effects(
        &session.master_fx,
        sample_rate,
        &format!("master bus{session_at}"),
    )?;
    let bus_order = bus_processing_order(&session.buses)?;
    Ok((bus_map, bus_order))
}

fn validate_tracks(
    session: &Session,
    bus_map: &BTreeMap<String, &Bus>,
    sample_rate: u32,
    project_root: &Path,
) -> Result<BTreeMap<String, ()>> {
    let mut track_names: BTreeMap<String, ()> = BTreeMap::new();
    for track in &session.tracks {
        let at = source_suffix(&track.source, project_root);
        crate::music::validate_bus_or_track_name(&track.name, "track")
            .map_err(|message| anyhow!("{message}{at}"))?;
        ensure!(
            track.bus == MASTER_BUS || bus_map.contains_key(&track.bus),
            "track `{}`{at} routes to unknown bus `{}` (expected `{MASTER_BUS}` or one of: {})",
            track.name,
            track.bus,
            bus_names_preview(bus_map)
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
    Ok(track_names)
}

fn attach_track_automation(
    prepared_tracks: &mut [PreparedTrack],
    automation: &HashMap<ParamTarget, ParamLane>,
) -> Result<()> {
    for track in prepared_tracks {
        track.fx_automation =
            fx_chain_automation(automation, track.fx.len(), |target| match target {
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
            for (target, lane) in automation {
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
    Ok(())
}

fn compute_tails(
    session: &Session,
    prepared_tracks: &[PreparedTrack],
    bus_map: &BTreeMap<String, &Bus>,
    sample_rate: u32,
) -> Result<(f64, f64)> {
    let master_fx_tail: f64 = session
        .master_fx
        .iter()
        .map(AudioEffect::tail_seconds)
        .sum();
    let mut max_tail = 0.0_f64;
    let mut max_vst_latency_seconds = 0.0_f64;

    for track in prepared_tracks {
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
    Ok((max_tail, max_vst_latency_seconds))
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
    let mut previous: Option<(Beat, Beat, String)> = None;
    for clip in &ordered {
        let clip_at = source_suffix(&clip.source, project_root);
        ensure!(
            clip.at >= Beat::from_integer(0),
            "MIDI track `{track}`{track_at} has a clip{clip_at} with negative start beat {}",
            format_beat(clip.at)
        );
        ensure!(
            clip.length > Beat::from_integer(0),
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
