//! VST3 instrument hosting behind a small backend boundary.
//!
//! Only this module talks to `vst3-host`; the rest of the engine deals in
//! [`VstInstrument`], plain parameter metadata and sample-frame notes. The VST3 backend
//! renders offline in fixed-size blocks with sample-accurate note/parameter scheduling,
//! reports and compensates plugin latency, and appends a tail allowance so releases and
//! effects can ring out.
//!
//! Limitations of this prototype backend:
//! - Plugins run in-process. A plugin that hard-crashes the process cannot be recovered;
//!   API errors, process() failures and non-finite output are reported clearly.
//! - Only mono or stereo instrument outputs are hosted.
//! - MIDI vocabulary is channel messages: notes, CC (including sustain/pedals/expression),
//!   and 14-bit pitch bend. Per-note articulation is expressed with ordinary notes/CC in
//!   Scheme rather than a dedicated VST3 note-expression API.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{anyhow, bail, ensure, Context, Result};
use vst3_host::audio::AudioBuffers;
use vst3_host::midi::{MidiChannel, MidiEvent, NoteExpressionInfo, NoteExpressionType};
use vst3_host::plugin::{Plugin, ProcessMode, TransportPosition};
use vst3_host::{NoteId, Parameter as HostParameter, Vst3Host};

use crate::automation::ParamLane;
use crate::music::{TimedControl, TimedControlKind, TimedNote, VstParamRef};

/// Maximum frames handed to the plugin in one processing call.
pub const VST3_BLOCK_SIZE: usize = 512;
/// How often parameter automation values are queued inside one block.
pub const VST3_AUTOMATION_INTERVAL: usize = 64;
/// Tail allowance for instruments that report no tail (release envelopes are patch-dependent).
pub const VST3_DEFAULT_TAIL_SECONDS: f64 = 3.0;
/// Conservative finite bound for plugins that report an infinite tail.
pub const VST3_INFINITE_TAIL_SECONDS: f64 = 5.0;

/// Backend-neutral plugin metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct VstHostInfo {
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub uid: String,
    pub category: String,
    pub audio_input_buses: u32,
    pub audio_output_buses: u32,
    pub output_channels: usize,
    pub has_midi_input: bool,
    pub has_midi_output: bool,
    pub has_gui: bool,
}

/// One plugin parameter in normalized VST3 terms: `min=0`, `max=1`, `default` and `value`
/// are normalized 0..=1. `step_count` follows VST3 semantics: 0 is continuous, 1 is a
/// two-state parameter, and `n` means `n + 1` discrete values.
#[derive(Clone, Debug, PartialEq)]
pub struct VstParameterInfo {
    pub id: u32,
    pub name: String,
    pub unit: String,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub step_count: i32,
    pub automatable: bool,
    pub read_only: bool,
    pub bypass: bool,
    pub value: f64,
}

/// One per-note expression dimension advertised by a plugin (`INoteExpressionController`).
/// Values are normalized 0..=1; bipolar dimensions (pan, tuning) center at 0.5.
#[derive(Clone, Debug, PartialEq)]
pub struct VstNoteExpressionInfo {
    /// VST3 note-expression type ID (0..5 are standard; custom IDs are plugin-defined).
    pub kind: u32,
    pub title: String,
    pub short_title: String,
    pub units: String,
    pub min: f64,
    pub max: f64,
    pub default_value: f64,
    pub step_count: i32,
    pub is_bipolar: bool,
    pub is_one_shot: bool,
    pub is_absolute: bool,
}

fn note_expression_type_id(kind: NoteExpressionType) -> Option<u32> {
    match kind {
        NoteExpressionType::Volume => Some(0),
        NoteExpressionType::Pan => Some(1),
        NoteExpressionType::Tuning => Some(2),
        NoteExpressionType::Vibrato => Some(3),
        NoteExpressionType::Expression => Some(4),
        NoteExpressionType::Brightness => Some(5),
        NoteExpressionType::Custom(id) => Some(id),
        _ => None,
    }
}

fn host_note_expression_type(kind: u32) -> NoteExpressionType {
    match kind {
        0 => NoteExpressionType::Volume,
        1 => NoteExpressionType::Pan,
        2 => NoteExpressionType::Tuning,
        3 => NoteExpressionType::Vibrato,
        4 => NoteExpressionType::Expression,
        5 => NoteExpressionType::Brightness,
        other => NoteExpressionType::Custom(other),
    }
}

/// Resolve a per-note expression frame/pitch to the most recently started note of that
/// pitch that is still sounding at `frame`. This is shared by the renderer and unit tests.
fn resolve_note_expression_target(
    notes: &[TimedNote],
    total_frames: usize,
    frame: usize,
    pitch: i32,
) -> Option<usize> {
    notes
        .iter()
        .enumerate()
        .filter(|(_, note)| {
            let effective_end = note.end_frame.min(total_frames);
            note.pitch == pitch
                && note.start_frame < total_frames
                && effective_end > note.start_frame
                && note.start_frame <= frame
                && frame < effective_end
        })
        .max_by_key(|(note_index, note)| (note.start_frame, *note_index))
        .map(|(note_index, _)| note_index)
}

fn from_host_note_expression(info: NoteExpressionInfo) -> Option<VstNoteExpressionInfo> {
    Some(VstNoteExpressionInfo {
        kind: note_expression_type_id(info.kind)?,
        title: info.title,
        short_title: info.short_title,
        units: info.units,
        min: info.min,
        max: info.max,
        default_value: info.default_value,
        step_count: info.step_count,
        is_bipolar: info.is_bipolar,
        is_one_shot: info.is_one_shot,
        is_absolute: info.is_absolute,
    })
}

/// Notes, MIDI control events and parameter automation for one offline track render.
#[derive(Clone, Copy)]
pub struct VstRenderRequest<'a> {
    pub notes: &'a [TimedNote],
    pub controls: &'a [TimedControl],
    pub param_lanes: &'a [(u32, ParamLane)],
    pub tempo: f64,
}

/// Backend abstraction so a future CLAP/other host can sit beside the VST3 backend.
trait VstBackend {
    fn info(&self) -> &VstHostInfo;
    fn parameters(&self) -> &[VstParameterInfo];
    fn note_expressions(&self) -> &[VstNoteExpressionInfo];
    fn helper_pid(&self) -> Option<u32>;
    fn reload_parameters(&mut self) -> Result<()>;
    fn load_preset(&mut self, path: &Path) -> Result<()>;
    fn save_preset(&mut self, path: &Path) -> Result<()>;
    fn set_parameter(&mut self, id: u32, value: f64) -> Result<()>;
    fn latency_samples(&self) -> u32;
    fn tail_samples(&self) -> u32;
    fn render(
        &mut self,
        request: VstRenderRequest<'_>,
        total_frames: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<()>;
}

/// A loaded VST3 instrument instance.
pub struct VstInstrument {
    backend: Box<dyn VstBackend>,
    sample_rate: u32,
}

impl VstInstrument {
    /// Load and validate an instrument. `sample_rate` and `tempo` configure the hosted
    /// plugin for the offline render; the instance starts in VST3 offline processing mode.
    pub fn load(path: &Path, sample_rate: u32, tempo: f64) -> Result<Self> {
        let backend = Vst3Backend::load(path, sample_rate, VST3_BLOCK_SIZE, tempo)?;
        Ok(Self {
            backend: Box::new(backend),
            sample_rate,
        })
    }

    pub fn info(&self) -> &VstHostInfo {
        self.backend.info()
    }

    pub fn parameters(&self) -> &[VstParameterInfo] {
        self.backend.parameters()
    }

    /// Per-note expression dimensions advertised by this plugin (empty when unsupported).
    pub fn note_expressions(&self) -> &[VstNoteExpressionInfo] {
        self.backend.note_expressions()
    }

    /// OS process id of the isolation helper, or `None` when hosted in-process.
    pub fn helper_pid(&self) -> Option<u32> {
        self.backend.helper_pid()
    }

    /// Resolve a parameter reference to its stable VST3 parameter ID.
    pub fn resolve_parameter(&self, reference: &VstParamRef) -> Result<u32> {
        resolve_parameter_ref(self.backend.parameters(), reference)
    }

    /// Load a `.vstpreset` or host preset JSON asset into the instance.
    pub fn load_preset(&mut self, path: &Path) -> Result<()> {
        self.backend.load_preset(path)?;
        self.backend.reload_parameters()
    }

    /// Explicitly snapshot the current plugin state to a `.vstpreset` or host preset JSON
    /// asset. Nothing is ever written back to project source automatically.
    pub fn save_preset(&mut self, path: &Path) -> Result<()> {
        self.backend.save_preset(path)
    }

    /// Validate and apply one source-level parameter override (normalized 0..=1).
    pub fn apply_parameter_override(&mut self, reference: &VstParamRef, value: f64) -> Result<u32> {
        let id = self.resolve_parameter(reference)?;
        self.set_parameter(id, value)?;
        Ok(id)
    }

    /// Validate and set a parameter by stable ID (normalized 0..=1).
    pub fn set_parameter(&mut self, id: u32, value: f64) -> Result<()> {
        ensure!(
            value.is_finite() && (0.0..=1.0).contains(&value),
            "VST parameter {id} value must be finite and in 0..=1, got {value}"
        );
        let parameter = self
            .backend
            .parameters()
            .iter()
            .find(|parameter| parameter.id == id)
            .ok_or_else(|| {
                anyhow!(
                    "VST plugin has no parameter with id {id} (available: {})",
                    parameter_preview(self.backend.parameters())
                )
            })?;
        ensure!(
            !parameter.read_only,
            "VST parameter {} (id {id}) is read-only",
            parameter_label(parameter)
        );
        self.backend.set_parameter(id, value)
    }

    /// Refresh cached parameter metadata/current values from the plugin.
    pub fn reload_parameters(&mut self) -> Result<()> {
        self.backend.reload_parameters()
    }

    /// Plugin-reported processing latency in samples.
    pub fn latency_samples(&self) -> u32 {
        self.backend.latency_samples()
    }

    /// Additional audio seconds to render after the session timeline ends.
    pub fn tail_seconds(&self) -> f64 {
        let tail = self.backend.tail_samples();
        if tail == 0 {
            VST3_DEFAULT_TAIL_SECONDS
        } else if tail == u32::MAX {
            VST3_INFINITE_TAIL_SECONDS
        } else {
            tail as f64 / self.sample_rate as f64 + 0.25
        }
    }

    /// Render the instrument into `left`/`right` (len >= `total_frames`), compensating its
    /// reported latency so output lines up with the session timeline.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        notes: &[TimedNote],
        controls: &[TimedControl],
        param_lanes: &[(u32, ParamLane)],
        tempo: f64,
        total_frames: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<()> {
        ensure!(
            left.len() >= total_frames && right.len() >= total_frames,
            "internal error: VST track buffers are shorter than the render length"
        );
        self.backend.render(
            VstRenderRequest {
                notes,
                controls,
                param_lanes,
                tempo,
            },
            total_frames,
            left,
            right,
        )
    }
}

/// Resolve an ID or unique parameter name against a parameter table.
pub fn resolve_parameter_ref(
    parameters: &[VstParameterInfo],
    reference: &VstParamRef,
) -> Result<u32> {
    match reference {
        VstParamRef::Id(id) => {
            if parameters.iter().any(|parameter| parameter.id == *id) {
                Ok(*id)
            } else {
                bail!(
                    "VST plugin has no parameter with id {id} (available: {})",
                    parameter_preview(parameters)
                )
            }
        }
        VstParamRef::Name(name) => {
            let matches: Vec<&VstParameterInfo> = parameters
                .iter()
                .filter(|parameter| parameter.name == *name)
                .collect();
            match matches.as_slice() {
                [parameter] => Ok(parameter.id),
                [] => bail!(
                    "VST plugin has no parameter named \"{name}\" (available: {})",
                    parameter_preview(parameters)
                ),
                _ => {
                    let ids = matches
                        .iter()
                        .map(|parameter| parameter.id.to_string())
                        .collect::<Vec<_>>()
                        .join(", ");
                    bail!(
                        "VST parameter name \"{name}\" is ambiguous (matches ids {ids}); address it by ID instead"
                    )
                }
            }
        }
    }
}

/// Human-readable parameter label for diagnostics.
pub fn parameter_label(parameter: &VstParameterInfo) -> String {
    format!("{} (id {})", parameter.name, parameter.id)
}

fn parameter_preview(parameters: &[VstParameterInfo]) -> String {
    if parameters.is_empty() {
        return "none".to_string();
    }
    let mut items: Vec<String> = parameters
        .iter()
        .take(12)
        .map(|parameter| format!("{} \"{}\"", parameter.id, parameter.name))
        .collect();
    if parameters.len() > items.len() {
        items.push(format!("... ({} total)", parameters.len()));
    }
    items.join(", ")
}

fn from_host_parameter(parameter: HostParameter) -> VstParameterInfo {
    VstParameterInfo {
        id: parameter.id,
        name: parameter.name,
        unit: parameter.unit,
        min: parameter.min,
        max: parameter.max,
        default: parameter.default,
        step_count: parameter.step_count,
        automatable: parameter.can_automate,
        read_only: parameter.is_read_only,
        bypass: parameter.is_bypass,
        value: parameter.value,
    }
}

struct Vst3Backend {
    plugin: Plugin,
    info: VstHostInfo,
    parameters: Vec<VstParameterInfo>,
    note_expressions: Vec<VstNoteExpressionInfo>,
    output_channels: usize,
    sample_rate: u32,
    block_size: usize,
    /// True after `set_parameter` until the processor has seen the queued change.
    pending_parameters: bool,
}

/// Process isolation is on by default: plugins run in the sibling `vst3-host-helper`
/// process so a hard crash (segfault/abort) cannot kill the host. Set
/// `MUJIC_VST3_PROCESS_ISOLATION=0` (or `in-process`) to host in-process instead, for example
/// when the helper binary is not deployed beside `mujic`.
fn process_isolation_enabled() -> bool {
    match std::env::var("MUJIC_VST3_PROCESS_ISOLATION") {
        Ok(value) => !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no" | "in-process" | "inprocess"
        ),
        Err(_) => true,
    }
}

impl Vst3Backend {
    fn load(path: &Path, sample_rate: u32, block_size: usize, tempo: f64) -> Result<Self> {
        ensure!(
            path.exists(),
            "VST3 plugin path does not exist: {}",
            path.display()
        );
        let mut builder = Vst3Host::builder()
            .sample_rate(sample_rate as f64)
            .block_size(block_size)
            .input_channels(0)
            .output_channels(2)
            .tempo(tempo)
            .time_signature(4, 4);
        let isolation = process_isolation_enabled();
        if isolation {
            builder = builder.with_process_isolation(true);
        }
        let mut host = builder
            .build()
            .with_context(|| format!("failed to configure VST3 host for {}", path.display()))?;
        let mut plugin = host.load_plugin(path).with_context(|| {
            if isolation {
                format!(
                    "failed to load VST3 plugin {} in the isolated helper process (build all binaries or set MUJIC_VST3_PROCESS_ISOLATION=0 to host in-process)",
                    path.display()
                )
            } else {
                format!("failed to load VST3 plugin {}", path.display())
            }
        })?;
        plugin
            .set_process_mode(ProcessMode::Offline)
            .with_context(|| {
                format!(
                    "VST3 plugin {} rejected offline processing mode",
                    path.display()
                )
            })?;

        let raw_info = plugin.info().clone();
        ensure!(
            raw_info.has_midi_input,
            "VST3 plugin `{}` ({}) has no MIDI input; mujic MIDI tracks need a VST3 instrument",
            raw_info.name,
            path.display()
        );
        let output_channels = plugin.output_channel_count();
        ensure!(
            output_channels == 1 || output_channels == 2,
            "VST3 plugin `{}` has {output_channels} active output channels; mujic currently hosts mono or stereo instrument outputs",
            raw_info.name
        );
        let info = VstHostInfo {
            name: raw_info.name,
            vendor: raw_info.vendor,
            version: raw_info.version,
            uid: raw_info.uid,
            category: raw_info.category,
            audio_input_buses: raw_info.audio_inputs,
            audio_output_buses: raw_info.audio_outputs,
            output_channels,
            has_midi_input: raw_info.has_midi_input,
            has_midi_output: raw_info.has_midi_output,
            has_gui: raw_info.has_gui,
        };
        let parameters = plugin
            .get_parameters()
            .with_context(|| format!("failed to enumerate parameters of `{}`", info.name))?
            .into_iter()
            .map(from_host_parameter)
            .collect();
        // Not every VST3 plugin implements INoteExpressionController; treat absence as
        // "no dimensions" rather than failing the load.
        let note_expressions = plugin
            .note_expressions()
            .unwrap_or_default()
            .into_iter()
            .filter_map(from_host_note_expression)
            .collect();

        Ok(Self {
            plugin,
            info,
            parameters,
            note_expressions,
            output_channels,
            sample_rate,
            block_size,
            pending_parameters: false,
        })
    }

    /// Push parameter changes queued by `set_parameter` into the processor with a zero-sample
    /// VST3 flush, so state saves capture them without advancing DSP history.
    fn flush_pending_parameters(&mut self) -> Result<()> {
        if !self.pending_parameters {
            return Ok(());
        }
        let was_processing = self.plugin.is_processing();
        if !was_processing {
            self.plugin.start_processing().with_context(|| {
                format!("failed to start VST3 plugin `{}` for flush", self.info.name)
            })?;
        }
        let mut buffers = AudioBuffers::new(0, self.output_channels, 0, self.sample_rate as f64);
        let result = self.plugin.process_audio(&mut buffers);
        let stopped = if was_processing {
            Ok(())
        } else {
            self.plugin.stop_processing().with_context(|| {
                format!(
                    "failed to stop VST3 plugin `{}` after flush",
                    self.info.name
                )
            })
        };
        result.with_context(|| {
            format!(
                "VST3 plugin `{}` failed while flushing queued parameter changes",
                self.info.name
            )
        })?;
        stopped?;
        self.pending_parameters = false;
        Ok(())
    }

    fn render_blocks(
        &mut self,
        request: VstRenderRequest<'_>,
        total_frames: usize,
        latency: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<()> {
        let raw_frames = total_frames
            .checked_add(latency)
            .ok_or_else(|| anyhow!("VST render length overflow"))?;
        let sample_rate_f = self.sample_rate as f64;
        let channels = self.output_channels;

        self.plugin
            .set_tempo(request.tempo)
            .context("failed to set VST transport tempo")?;
        self.plugin
            .set_transport_position(TransportPosition::default())
            .context("failed to reset VST transport position")?;
        self.plugin
            .set_playing(true)
            .context("failed to start VST transport")?;

        #[derive(Clone)]
        enum ActionKind {
            NoteOff {
                note_index: usize,
                pitch: u8,
            },
            Control(TimedControlKind),
            NoteOn {
                note_index: usize,
                pitch: u8,
                velocity: u8,
            },
            NoteExpression {
                note_index: usize,
                pitch: i32,
                kind: u32,
                value: f64,
            },
        }

        #[derive(Clone)]
        struct Action {
            frame: usize,
            /// 0 = note-off, 1 = channel-wide control, 2 = note-on, 3 = note-targeted
            /// control/expression. This gives note-off < control < note-on < poly pressure /
            /// note-expression ordering at the same frame.
            order: u8,
            /// Stable ordering within one frame, preserving control-event order.
            seq: usize,
            kind: ActionKind,
        }

        let mut actions: Vec<Action> = Vec::new();
        let mut seq = 0usize;
        for (note_index, note) in request.notes.iter().enumerate() {
            if note.start_frame >= total_frames {
                continue;
            }
            let start = note.start_frame;
            let end = note.end_frame.min(total_frames);
            if end <= start {
                continue;
            }
            ensure!(
                (0..=127).contains(&note.pitch),
                "VST note has pitch {} outside MIDI 0..=127",
                note.pitch
            );
            let pitch = note.pitch as u8;
            let velocity = note.velocity.clamp(1, 127) as u8;
            actions.push(Action {
                frame: start,
                order: 2,
                seq,
                kind: ActionKind::NoteOn {
                    note_index,
                    pitch,
                    velocity,
                },
            });
            seq += 1;
            actions.push(Action {
                frame: end,
                order: 0,
                seq,
                kind: ActionKind::NoteOff { note_index, pitch },
            });
            seq += 1;
        }
        for control in request.controls {
            if control.frame >= total_frames {
                continue;
            }
            if let TimedControlKind::NoteExpression { pitch, kind, value } = control.kind {
                // Per-note expression targets the most recently started note of that pitch
                // that is still sounding at this frame. Note-on is scheduled before
                // note-expression at the same frame, so an expression at a note onset works.
                let target = resolve_note_expression_target(
                    request.notes,
                    total_frames,
                    control.frame,
                    pitch,
                )
                .ok_or_else(|| {
                    anyhow!(
                        "VST note-expression at frame {} targets pitch {} but no active note of that pitch exists",
                        control.frame,
                        pitch
                    )
                })?;
                actions.push(Action {
                    frame: control.frame,
                    order: 3,
                    seq,
                    kind: ActionKind::NoteExpression {
                        note_index: target,
                        pitch,
                        kind,
                        value,
                    },
                });
                seq += 1;
                continue;
            }
            actions.push(Action {
                frame: control.frame,
                order: control.kind.schedule_order(),
                seq,
                kind: ActionKind::Control(control.kind.clone()),
            });
            seq += 1;
        }
        actions.sort_by_key(|action| (action.frame, action.order, action.seq));

        let base_values: HashMap<u32, f64> = self
            .parameters
            .iter()
            .map(|parameter| (parameter.id, parameter.value))
            .collect();
        let mut last_sent = base_values.clone();
        let mut note_ids: Vec<Option<NoteId>> = vec![None; request.notes.len()];

        let mut raw_left = vec![0.0_f32; raw_frames];
        let mut raw_right = vec![0.0_f32; raw_frames];
        let mut buffers = AudioBuffers::new(0, channels, self.block_size, sample_rate_f);
        let mut raw_frame = 0usize;
        let mut action_index = 0usize;

        while raw_frame < raw_frames {
            let frames = self.block_size.min(raw_frames - raw_frame);
            for buffer in buffers.outputs.iter_mut().take(channels) {
                if buffer.len() != frames {
                    buffer.resize(frames, 0.0);
                }
                buffer.fill(0.0);
            }

            // Sample-accurate MIDI notes and channel messages: queue every action that falls
            // in this block.
            while action_index < actions.len()
                && actions[action_index].frame < raw_frame.saturating_add(frames)
            {
                let action = actions[action_index].clone();
                let offset = action.frame.saturating_sub(raw_frame) as i32;
                match action.kind {
                    ActionKind::NoteOff { note_index, pitch } => {
                        if let Some(id) = note_ids[note_index] {
                            self.plugin.note_off_at(id, offset).with_context(|| {
                                format!(
                                    "failed to schedule VST note-off for MIDI {pitch} at frame {}",
                                    action.frame
                                )
                            })?;
                        }
                    }
                    ActionKind::Control(kind) => {
                        let event = match kind {
                            TimedControlKind::ControlChange { controller, value } => {
                                MidiEvent::ControlChange {
                                    channel: MidiChannel::Ch1,
                                    controller,
                                    value,
                                }
                            }
                            TimedControlKind::PitchBend { value } => MidiEvent::PitchBend {
                                channel: MidiChannel::Ch1,
                                value,
                            },
                            TimedControlKind::ChannelAftertouch { pressure } => {
                                MidiEvent::ChannelAftertouch {
                                    channel: MidiChannel::Ch1,
                                    pressure,
                                }
                            }
                            TimedControlKind::PolyAftertouch { pitch, pressure } => {
                                MidiEvent::PolyAftertouch {
                                    channel: MidiChannel::Ch1,
                                    note: pitch.clamp(0, 127) as u8,
                                    pressure,
                                }
                            }
                            TimedControlKind::NoteExpression { .. } => {
                                bail!("internal error: note-expression was not lowered to a note action")
                            }
                        };
                        self.plugin
                            .send_midi_event_at(event, offset)
                            .with_context(|| {
                                format!(
                                    "failed to schedule VST control event at frame {}",
                                    action.frame
                                )
                            })?;
                    }
                    ActionKind::NoteOn {
                        note_index,
                        pitch,
                        velocity,
                    } => {
                        let id = self
                            .plugin
                            .note_on_at(MidiChannel::Ch1, pitch, velocity, offset)
                            .with_context(|| {
                                format!(
                                    "failed to schedule VST note-on for MIDI {pitch} at frame {}",
                                    action.frame
                                )
                            })?;
                        note_ids[note_index] = Some(id);
                    }
                    ActionKind::NoteExpression {
                        note_index,
                        pitch,
                        kind,
                        value,
                    } => {
                        let id = note_ids[note_index].ok_or_else(|| {
                            anyhow!(
                                "VST note-expression for pitch {pitch} at frame {} has no started note id",
                                action.frame
                            )
                        })?;
                        self.plugin
                            .send_note_expression_at(
                                id,
                                host_note_expression_type(kind),
                                value,
                                offset,
                            )
                            .with_context(|| {
                                format!(
                                    "failed to schedule VST note-expression for pitch {pitch} at frame {}",
                                    action.frame
                                )
                            })?;
                    }
                }
                action_index += 1;
            }

            // Control-rate automation points every VST3_AUTOMATION_INTERVAL frames.
            let mut offset = 0usize;
            while offset < frames {
                let frame = raw_frame + offset;
                for (param_id, lane) in request.param_lanes {
                    let base = base_values.get(param_id).copied().unwrap_or(0.0);
                    let value = lane
                        .value_at_frame(frame, request.tempo, self.sample_rate, base)
                        .clamp(0.0, 1.0);
                    let changed = last_sent
                        .get(param_id)
                        .is_none_or(|previous| (previous - value).abs() > 1e-9);
                    if changed {
                        self.plugin
                            .set_parameter_at(*param_id, value, offset as i32)
                            .with_context(|| {
                                format!(
                                    "failed to schedule VST parameter {param_id} at frame {frame}"
                                )
                            })?;
                        last_sent.insert(*param_id, value);
                    }
                }
                offset += VST3_AUTOMATION_INTERVAL;
            }

            self.plugin.process_audio(&mut buffers).with_context(|| {
                format!(
                    "VST3 plugin `{}` failed while rendering block at frame {raw_frame}",
                    self.info.name
                )
            })?;

            for (channel, source) in buffers.outputs.iter().enumerate().take(channels) {
                for index in 0..frames {
                    let sample = source[index];
                    if !sample.is_finite() {
                        bail!(
                            "VST3 plugin `{}` produced a non-finite sample on output channel {} at frame {}",
                            self.info.name,
                            channel + 1,
                            raw_frame + index
                        );
                    }
                    if channel == 0 {
                        raw_left[raw_frame + index] = sample;
                    } else {
                        raw_right[raw_frame + index] = sample;
                    }
                }
            }
            raw_frame += frames;
        }
        self.pending_parameters = false;

        // Compensate plugin latency: output at raw frame latency + i belongs at session frame i.
        for index in 0..total_frames {
            let source = latency + index;
            let mono = raw_left[source];
            left[index] = mono;
            right[index] = if channels == 1 {
                mono
            } else {
                raw_right[source]
            };
        }
        Ok(())
    }
}

impl VstBackend for Vst3Backend {
    fn info(&self) -> &VstHostInfo {
        &self.info
    }

    fn parameters(&self) -> &[VstParameterInfo] {
        &self.parameters
    }

    fn note_expressions(&self) -> &[VstNoteExpressionInfo] {
        &self.note_expressions
    }

    fn helper_pid(&self) -> Option<u32> {
        self.plugin.isolation_pid()
    }

    fn reload_parameters(&mut self) -> Result<()> {
        let parameters = self
            .plugin
            .get_parameters()
            .with_context(|| format!("failed to refresh parameters of `{}`", self.info.name))?;
        self.parameters = parameters.into_iter().map(from_host_parameter).collect();
        Ok(())
    }

    fn load_preset(&mut self, path: &Path) -> Result<()> {
        ensure!(
            path.is_file(),
            "VST3 preset file does not exist: {}",
            path.display()
        );
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase);
        match extension.as_deref() {
            Some("vstpreset") => self
                .plugin
                .load_vstpreset(path)
                .with_context(|| format!("failed to load VST3 preset {}", path.display()))?,
            Some("json") => self
                .plugin
                .load_preset(path)
                .with_context(|| format!("failed to load VST3 preset {}", path.display()))?,
            _ => bail!(
                "unsupported VST3 preset file `{}`: expected a .vstpreset or .json preset",
                path.display()
            ),
        }
        Ok(())
    }

    fn save_preset(&mut self, path: &Path) -> Result<()> {
        self.flush_pending_parameters()?;
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase);
        match extension.as_deref() {
            Some("vstpreset") => self
                .plugin
                .save_vstpreset(path)
                .with_context(|| format!("failed to save VST3 preset {}", path.display()))?,
            Some("json") => self
                .plugin
                .save_preset(path)
                .with_context(|| format!("failed to save VST3 preset {}", path.display()))?,
            _ => bail!(
                "unsupported VST3 preset file `{}`: expected a .vstpreset or .json preset",
                path.display()
            ),
        }
        Ok(())
    }

    fn set_parameter(&mut self, id: u32, value: f64) -> Result<()> {
        let parameter = self
            .parameters
            .iter()
            .find(|parameter| parameter.id == id)
            .ok_or_else(|| {
                anyhow!(
                    "VST plugin has no parameter with id {id} (available: {})",
                    parameter_preview(&self.parameters)
                )
            })?;
        ensure!(
            !parameter.read_only,
            "VST parameter {} is read-only",
            parameter_label(parameter)
        );
        self.plugin.set_parameter(id, value).with_context(|| {
            format!(
                "failed to set VST parameter {} to {value}",
                parameter_label(parameter)
            )
        })?;
        self.pending_parameters = true;
        Ok(())
    }

    fn latency_samples(&self) -> u32 {
        self.plugin.latency_samples()
    }

    fn tail_samples(&self) -> u32 {
        self.plugin.tail_samples()
    }

    fn render(
        &mut self,
        request: VstRenderRequest<'_>,
        total_frames: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<()> {
        if total_frames == 0 {
            return Ok(());
        }
        let latency = self.plugin.latency_samples() as usize;
        let raw_frames = total_frames
            .checked_add(latency)
            .ok_or_else(|| anyhow!("VST render length overflow"))?;
        // Keep the allocation bounded even if a misbehaving plugin reports an absurd latency.
        ensure!(
            raw_frames <= 48_000 * 60 * 60,
            "VST3 plugin `{}` reports {latency} samples of latency, which exceeds the render safety limit",
            self.info.name
        );

        self.plugin
            .start_processing()
            .with_context(|| format!("failed to start VST3 plugin `{}`", self.info.name))?;
        let result = self.render_blocks(request, total_frames, latency, left, right);
        let stopped = self
            .plugin
            .stop_processing()
            .with_context(|| format!("failed to stop VST3 plugin `{}`", self.info.name));
        result?;
        stopped?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(id: u32, name: &str) -> VstParameterInfo {
        VstParameterInfo {
            id,
            name: name.to_string(),
            unit: String::new(),
            min: 0.0,
            max: 1.0,
            default: 0.5,
            step_count: 0,
            automatable: true,
            read_only: false,
            bypass: false,
            value: 0.5,
        }
    }

    #[test]
    fn resolves_parameter_ids_and_unique_names() {
        let parameters = vec![param(0, "Volume"), param(7, "Cutoff")];
        assert_eq!(
            resolve_parameter_ref(&parameters, &VstParamRef::Id(7)).unwrap(),
            7
        );
        assert_eq!(
            resolve_parameter_ref(&parameters, &VstParamRef::Name("Cutoff".into())).unwrap(),
            7
        );
        assert!(resolve_parameter_ref(&parameters, &VstParamRef::Id(9)).is_err());
        assert!(resolve_parameter_ref(&parameters, &VstParamRef::Name("Nope".into())).is_err());
    }

    #[test]
    fn note_expression_targets_latest_active_note_of_pitch() {
        let notes = vec![
            TimedNote {
                start_frame: 0,
                end_frame: 100,
                pitch: 60,
                velocity: 90,
            },
            TimedNote {
                start_frame: 50,
                end_frame: 200,
                pitch: 60,
                velocity: 90,
            },
            TimedNote {
                start_frame: 10,
                end_frame: 300,
                pitch: 64,
                velocity: 90,
            },
        ];
        assert_eq!(
            resolve_note_expression_target(&notes, 1_000, 20, 60),
            Some(0)
        );
        assert_eq!(
            resolve_note_expression_target(&notes, 1_000, 60, 60),
            Some(1)
        );
        assert_eq!(
            resolve_note_expression_target(&notes, 1_000, 50, 60),
            Some(1)
        );
        assert_eq!(
            resolve_note_expression_target(&notes, 1_000, 199, 60),
            Some(1)
        );
        assert_eq!(resolve_note_expression_target(&notes, 1_000, 200, 60), None);
        assert_eq!(
            resolve_note_expression_target(&notes, 1_000, 10, 64),
            Some(2)
        );
        assert_eq!(resolve_note_expression_target(&notes, 1_000, 9, 64), None);
        assert_eq!(resolve_note_expression_target(&notes, 100, 100, 64), None);
        assert_eq!(host_note_expression_type(0), NoteExpressionType::Volume);
        assert_eq!(host_note_expression_type(5), NoteExpressionType::Brightness);
        assert_eq!(
            host_note_expression_type(100_001),
            NoteExpressionType::Custom(100_001)
        );
    }

    #[test]
    fn duplicate_parameter_names_require_an_id() {
        let parameters = vec![param(1, "Level"), param(2, "Level")];
        let error = resolve_parameter_ref(&parameters, &VstParamRef::Name("Level".into()))
            .unwrap_err()
            .to_string();
        assert!(error.contains("ambiguous"), "{error}");
        assert!(error.contains("1, 2"), "{error}");
    }
}
