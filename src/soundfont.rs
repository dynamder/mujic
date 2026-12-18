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

use anyhow::{anyhow, ensure, Context, Result};
use rustysynth::{Preset, SoundFont, Synthesizer, SynthesizerSettings};

use crate::music::SoundFontSource;

/// Audio rendered after the last note-off so SoundFont release envelopes can finish.
/// RustySynth does not expose the longest release in a bank, so this is a conservative tail.
pub const RELEASE_TAIL_SECONDS: f64 = 3.0;

/// A note after clip placement/local-beat conversion, in output sample frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimedNote {
    pub start_frame: usize,
    pub end_frame: usize,
    pub pitch: i32,
    pub velocity: i32,
}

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
struct ScheduledEvent {
    frame: usize,
    /// `false` sorts before `true` at the same frame, so note-offs happen before note-ons.
    note_on: bool,
    channel: usize,
    pitch: i32,
    velocity: i32,
}

/// Render a MIDI track's notes with a SoundFont into `left`/`right` (which start as silence).
pub fn render_notes(
    source: &SoundFontSource,
    soundfont: &Arc<SoundFont>,
    notes: &[TimedNote],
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
            note_on: true,
            channel,
            pitch: note.pitch,
            velocity: note.velocity.clamp(1, 127),
        });
        if end < total_frames {
            events.push(ScheduledEvent {
                frame: end,
                note_on: false,
                channel,
                pitch: note.pitch,
                velocity: 0,
            });
        }
    }

    if events.is_empty() {
        return Ok(());
    }
    events.sort_by_key(|event| (event.frame, event.note_on));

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
            if event.note_on {
                synthesizer.note_on(event.channel as i32, event.pitch, event.velocity);
            } else {
                synthesizer.note_off(event.channel as i32, event.pitch);
            }
            index += 1;
        }
    }

    if cursor < total_frames {
        synthesizer.render(&mut out_left[cursor..], &mut out_right[cursor..]);
    }

    Ok(())
}
