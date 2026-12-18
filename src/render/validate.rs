use anyhow::{anyhow, ensure, Result};

use crate::music::{
    AudioEffect, Beat, ControlEvent, ControlEventKind, NoteEvent, TimedControl, TimedControlKind,
    TimedNote,
};
use crate::vst::{VstInstrument, VstNoteExpressionInfo};

pub(super) fn validate_strip(gain: f64, pan: f64, context: &str) -> Result<()> {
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

pub(super) fn validate_effects(
    effects: &[AudioEffect],
    sample_rate: u32,
    context: &str,
) -> Result<()> {
    for effect in effects {
        effect.validate_parameters().map_err(|error| {
            anyhow!(
                "{context} contains an invalid effect for sample rate {sample_rate}: {} ({error})",
                effect.summary()
            )
        })?;
        if let Some(frequency) = effect.filter_frequency() {
            let limit = sample_rate as f64 * 0.45;
            ensure!(
                frequency <= limit,
                "{context} contains an invalid effect for sample rate {sample_rate}: {} (frequency {frequency} Hz exceeds the Nyquist-safe limit of {limit} Hz)",
                effect.summary()
            );
        }
    }
    Ok(())
}

pub(super) fn validate_note_event(event: &NoteEvent, track: &str) -> Result<()> {
    ensure!(
        event.start >= Beat::from_integer(0),
        "track `{track}` contains a note with a negative start beat"
    );
    ensure!(
        event.duration > Beat::from_integer(0),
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

pub(super) fn validate_control_event(event: &ControlEvent, track: &str) -> Result<()> {
    ensure!(
        event.at >= Beat::from_integer(0),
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

pub(super) fn validate_vst_note_expressions(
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
pub(super) fn ensure_pedal_release(controls: &mut Vec<TimedControl>, notes: &[TimedNote]) {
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
