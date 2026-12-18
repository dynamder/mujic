//! SoundFont 2 offline rendering backed by `rustysynth`.
//!
//! A MIDI track is rendered by scheduling note-on/note-off pairs at sample positions,
//! rendering the gaps between events, and letting the SoundFont engine synthesize the
//! instrument. Overlapping notes of the same pitch are spread across MIDI channels so
//! that each note keeps its own duration.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::Arc;

use anyhow::{anyhow, bail, ensure, Context, Result};
use rustysynth::{Preset, SoundFont, Synthesizer, SynthesizerSettings};

use crate::music::{SoundFontSource, TimedControl, TimedControlKind, TimedNote};

/// Audio rendered after the last note-off so SoundFont release envelopes can finish.
/// RustySynth does not expose the longest release in a bank, so this is a conservative tail.
pub const RELEASE_TAIL_SECONDS: f64 = 3.0;

pub fn load_soundfont(path: &Path) -> Result<Arc<SoundFont>> {
    let file =
        File::open(path).with_context(|| format!("failed to open SoundFont {}", path.display()))?;
    let mut reader = BufReader::new(file);
    let soundfont = SoundFont::new(&mut reader)
        .map_err(|error| anyhow!("failed to parse SoundFont {}: {error}", path.display()))?;
    Ok(Arc::new(soundfont))
}

pub fn find_preset(soundfont: &SoundFont, bank: i32, program: i32) -> Option<&Preset> {
    soundfont
        .get_presets()
        .iter()
        .find(|preset| preset.get_bank_number() == bank && preset.get_patch_number() == program)
}

pub fn preset_name(soundfont: &SoundFont, bank: i32, program: i32) -> Result<String> {
    let preset = find_preset(soundfont, bank, program).ok_or_else(|| {
        anyhow!(
            "SoundFont has no preset at bank {} program {} (available: {})",
            bank,
            program,
            available_presets_preview(soundfont)
        )
    })?;
    Ok(preset.get_name().to_string())
}

pub fn available_presets_preview(soundfont: &SoundFont) -> String {
    let presets = soundfont.get_presets();
    let mut names: Vec<String> = presets
        .iter()
        .take(12)
        .map(|preset| {
            format!(
                "{}:{} {}",
                preset.get_bank_number(),
                preset.get_patch_number(),
                preset.get_name()
            )
        })
        .collect();
    if presets.len() > names.len() {
        names.push(format!("... ({} total)", presets.len()));
    }
    names.join(", ")
}

#[derive(Clone, Debug)]
enum ScheduledEventKind {
    NoteOn { pitch: i32, velocity: i32 },
    NoteOff { pitch: i32 },
    Control(TimedControlKind),
}

#[derive(Clone, Debug)]
struct ScheduledEvent {
    frame: usize,
    /// 0 = note-off, 1 = control change, 2 = note-on. This ordering makes pedal/CC/bend
    /// changes at a frame take effect before a note starts there, while note-offs happen
    /// before a coincident new note.
    order: u8,
    /// Stable ordering within one frame: preserves control-event order from the pattern.
    seq: usize,
    channel: usize,
    kind: ScheduledEventKind,
}

/// Render a MIDI track's notes and control events with a SoundFont into `left`/`right`
/// (which start as silence).
#[allow(clippy::too_many_arguments)]
pub fn render_notes(
    source: &SoundFontSource,
    soundfont: &Arc<SoundFont>,
    notes: &[TimedNote],
    controls: &[TimedControl],
    sample_rate: u32,
    total_frames: usize,
    left: &mut [f32],
    right: &mut [f32],
) -> Result<()> {
    ensure!(
        left.len() >= total_frames && right.len() >= total_frames,
        "internal error: track buffers are shorter than the render length"
    );
    if notes.is_empty() || total_frames == 0 {
        return Ok(());
    }
    ensure!(
        find_preset(soundfont, source.bank, source.program).is_some(),
        "SoundFont has no preset at bank {} program {} (available: {})",
        source.bank,
        source.program,
        available_presets_preview(soundfont)
    );

    let mut ordered: Vec<&TimedNote> = notes.iter().collect();
    ordered.sort_by_key(|note| (note.start_frame, note.end_frame, note.pitch));

    // Greedily assign a channel where no still-ringing note of the same pitch exists.
    let mut active: [Vec<(i32, usize)>; 16] = std::array::from_fn(|_| Vec::new());
    let mut used_channels = [false; 16];
    let mut events: Vec<ScheduledEvent> = Vec::with_capacity(ordered.len() * 2);
    let mut seq = 0usize;

    for note in ordered {
        if note.start_frame >= total_frames {
            continue;
        }
        let start = note.start_frame;
        let end = note.end_frame.min(total_frames);
        if end <= start {
            continue;
        }

        let channel = (0..16)
            .find(|&channel| {
                !active[channel]
                    .iter()
                    .any(|&(pitch, active_end)| pitch == note.pitch && active_end > start)
            })
            .ok_or_else(|| {
                anyhow!(
                    "too many overlapping notes of pitch {} (more than 16 simultaneous voices)",
                    note.pitch
                )
            })?;

        active[channel].push((note.pitch, end));
        used_channels[channel] = true;
        events.push(ScheduledEvent {
            frame: start,
            order: 2,
            seq,
            channel,
            kind: ScheduledEventKind::NoteOn {
                pitch: note.pitch,
                velocity: note.velocity.clamp(1, 127),
            },
        });
        seq += 1;
        if end < total_frames {
            events.push(ScheduledEvent {
                frame: end,
                order: 0,
                seq,
                channel,
                kind: ScheduledEventKind::NoteOff { pitch: note.pitch },
            });
            seq += 1;
        }
    }

    // rustysynth spreads overlapping same-pitch notes across channels, so track-level
    // control events are broadcast to every channel the track uses.
    for control in controls {
        if control.frame >= total_frames {
            continue;
        }
        for (channel, used) in used_channels.iter().enumerate() {
            if *used {
                events.push(ScheduledEvent {
                    frame: control.frame,
                    order: control.kind.schedule_order(),
                    seq,
                    channel,
                    kind: ScheduledEventKind::Control(control.kind.clone()),
                });
            }
        }
        seq += 1;
    }

    if events.is_empty() {
        return Ok(());
    }
    events.sort_by_key(|event| (event.frame, event.order, event.seq, event.channel));

    let mut settings = SynthesizerSettings::new(sample_rate as i32);
    settings.enable_reverb_and_chorus = false;
    settings.maximum_polyphony = 128;
    let mut synthesizer = Synthesizer::new(soundfont, &settings)
        .map_err(|error| anyhow!("failed to create SoundFont synthesizer: {error}"))?;
    synthesizer.set_master_volume(source.gain as f32);

    for (channel, used) in used_channels.iter().enumerate() {
        if *used {
            // rustysynth uses CC0 as the bank selector and program change for the patch.
            synthesizer.process_midi_message(channel as i32, 0xB0, 0x00, source.bank);
            synthesizer.process_midi_message(channel as i32, 0xC0, source.program, 0);
        }
    }

    let out_left = &mut left[..total_frames];
    let out_right = &mut right[..total_frames];
    let mut cursor = 0usize;
    let mut index = 0usize;

    while index < events.len() {
        let frame = events[index].frame;
        if frame > cursor {
            synthesizer.render(&mut out_left[cursor..frame], &mut out_right[cursor..frame]);
            cursor = frame;
        }
        while index < events.len() && events[index].frame == frame {
            let event = &events[index];
            match event.kind {
                ScheduledEventKind::NoteOn { pitch, velocity } => {
                    synthesizer.note_on(event.channel as i32, pitch, velocity);
                }
                ScheduledEventKind::NoteOff { pitch } => {
                    synthesizer.note_off(event.channel as i32, pitch);
                }
                ScheduledEventKind::Control(TimedControlKind::ControlChange {
                    controller,
                    value,
                }) => {
                    synthesizer.process_midi_message(
                        event.channel as i32,
                        0xB0,
                        controller as i32,
                        value as i32,
                    );
                }
                ScheduledEventKind::Control(TimedControlKind::PitchBend { value }) => {
                    let lsb = (value & 0x7F) as i32;
                    let msb = ((value >> 7) & 0x7F) as i32;
                    synthesizer.process_midi_message(event.channel as i32, 0xE0, lsb, msb);
                }
                ScheduledEventKind::Control(TimedControlKind::ChannelAftertouch { pressure }) => {
                    // rustysynth currently ignores 0xD0 messages, but forwarding keeps the
                    // SoundFont backend aligned with the MIDI event model for future upgrades.
                    synthesizer.process_midi_message(
                        event.channel as i32,
                        0xD0,
                        pressure as i32,
                        0,
                    );
                }
                ScheduledEventKind::Control(TimedControlKind::PolyAftertouch {
                    pitch,
                    pressure,
                }) => {
                    // Forwarded but currently ignored by rustysynth's message handler.
                    synthesizer.process_midi_message(
                        event.channel as i32,
                        0xA0,
                        pitch,
                        pressure as i32,
                    );
                }
                ScheduledEventKind::Control(TimedControlKind::NoteExpression { .. }) => {
                    bail!(
                        "SoundFont renderer cannot render VST3 note-expression events; use a VST3 instrument or CC/pitch bend instead"
                    );
                }
            }
            index += 1;
        }
    }

    if cursor < total_frames {
        synthesizer.render(&mut out_left[cursor..], &mut out_right[cursor..]);
    }

    Ok(())
}
