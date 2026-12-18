use std::collections::HashMap;

use anyhow::{anyhow, bail, ensure, Context, Result};
use vst3_host::audio::AudioBuffers;
use vst3_host::midi::{MidiChannel, MidiEvent};
use vst3_host::plugin::TransportPosition;
use vst3_host::NoteId;

use crate::music::TimedControlKind;

use super::expressions::{host_note_expression_type, resolve_note_expression_target};
use super::host::Vst3Backend;
use super::{VstRenderRequest, VST3_AUTOMATION_INTERVAL};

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
fn build_actions(request: VstRenderRequest<'_>, total_frames: usize) -> Result<Vec<Action>> {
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
            let target =
                resolve_note_expression_target(request.notes, total_frames, control.frame, pitch)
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
    Ok(actions)
}

pub(super) fn render_blocks(
    backend: &mut Vst3Backend,
    request: VstRenderRequest<'_>,
    total_frames: usize,
    latency: usize,
    left: &mut [f32],
    right: &mut [f32],
) -> Result<()> {
    let raw_frames = total_frames
        .checked_add(latency)
        .ok_or_else(|| anyhow!("VST render length overflow"))?;
    let sample_rate_f = backend.sample_rate as f64;
    let channels = backend.output_channels;

    backend
        .plugin
        .set_tempo(request.tempo)
        .context("failed to set VST transport tempo")?;
    backend
        .plugin
        .set_transport_position(TransportPosition::default())
        .context("failed to reset VST transport position")?;
    backend
        .plugin
        .set_playing(true)
        .context("failed to start VST transport")?;
    let actions = build_actions(request, total_frames)?;
    let base_values: HashMap<u32, f64> = backend
        .parameters
        .iter()
        .map(|parameter| (parameter.id, parameter.value))
        .collect();
    let mut last_sent = base_values.clone();
    let mut note_ids: Vec<Option<NoteId>> = vec![None; request.notes.len()];

    let mut raw_left = vec![0.0_f32; raw_frames];
    let mut raw_right = vec![0.0_f32; raw_frames];
    let mut buffers = AudioBuffers::new(0, channels, backend.block_size, sample_rate_f);
    let mut raw_frame = 0usize;
    let mut action_index = 0usize;

    while raw_frame < raw_frames {
        let frames = backend.block_size.min(raw_frames - raw_frame);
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
                        backend.plugin.note_off_at(id, offset).with_context(|| {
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
                            bail!(
                                "internal error: note-expression was not lowered to a note action"
                            )
                        }
                    };
                    backend
                        .plugin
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
                    let id = backend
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
                    backend.plugin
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
                    .value_at_frame(frame, request.tempo, backend.sample_rate, base)
                    .clamp(0.0, 1.0);
                let changed = last_sent
                    .get(param_id)
                    .is_none_or(|previous| (previous - value).abs() > 1e-9);
                if changed {
                    backend
                        .plugin
                        .set_parameter_at(*param_id, value, offset as i32)
                        .with_context(|| {
                            format!("failed to schedule VST parameter {param_id} at frame {frame}")
                        })?;
                    last_sent.insert(*param_id, value);
                }
            }
            offset += VST3_AUTOMATION_INTERVAL;
        }

        backend
            .plugin
            .process_audio(&mut buffers)
            .with_context(|| {
                format!(
                    "VST3 plugin `{}` failed while rendering block at frame {raw_frame}",
                    backend.info.name
                )
            })?;

        for (channel, source) in buffers.outputs.iter().enumerate().take(channels) {
            for index in 0..frames {
                let sample = source[index];
                if !sample.is_finite() {
                    bail!(
                        "VST3 plugin `{}` produced a non-finite sample on output channel {} at frame {}",
                        backend.info.name,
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
    backend.pending_parameters = false;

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
