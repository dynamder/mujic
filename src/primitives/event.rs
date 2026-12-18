use steel::rerrs::ErrorKind;
use steel::rvals::SteelVal;

use crate::music::{ControlEvent, ControlEventKind, NoteEvent};

use super::convert::{
    fail, finite_number, in_range, int_from_steel, list_items, parse_beat_at_least_zero,
    parse_positive_beat, pitch_from_steel, string_from_steel, with_context, SteelResult,
};

/// Parse one ordinary note record `(start duration pitch velocity)`.
fn note_event_from_steel(value: &SteelVal, context: &str) -> SteelResult<NoteEvent> {
    let fields = list_items(value, context)?;
    if fields.len() != 4 {
        return Err(fail(
            ErrorKind::Generic,
            format!(
                "{context}: note event must be a list (start duration pitch velocity), got {} field(s)",
                fields.len()
            ),
        ));
    }
    let start = parse_beat_at_least_zero(&fields[0], &format!("{context} start"))?;
    let duration = parse_positive_beat(&fields[1], &format!("{context} duration"))?;
    let pitch = pitch_from_steel(&fields[2]).map_err(|error| with_context(error, context))?;
    let velocity = int_from_steel(&fields[3], &format!("{context} velocity"))?;
    if !(1..=127).contains(&velocity) {
        return Err(fail(
            ErrorKind::Generic,
            format!("{context}: velocity must be an integer in 1..=127, got {velocity}"),
        ));
    }
    Ok(NoteEvent {
        start,
        duration,
        pitch,
        velocity: velocity as i32,
    })
}

fn parse_note_expression_kind(value: &SteelVal, context: &str) -> SteelResult<u32> {
    match value {
        SteelVal::SymbolV(_) | SteelVal::StringV(_) => {
            let name = string_from_steel(value, context)?.to_ascii_lowercase();
            match name.as_str() {
                "volume" => Ok(0),
                "pan" => Ok(1),
                "tuning" => Ok(2),
                "vibrato" => Ok(3),
                "expression" => Ok(4),
                "brightness" => Ok(5),
                other => Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: unknown note-expression kind `{other}` (expected volume, pan, tuning, vibrato, expression, brightness or a custom type ID)"
                    ),
                )),
            }
        }
        _ => {
            let id = int_from_steel(value, context)?;
            if id < 0 {
                return Err(fail(
                    ErrorKind::Generic,
                    format!("{context}: note-expression type ID must not be negative, got {id}"),
                ));
            }
            if id > 199_999 {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: note-expression type ID must be in 0..=199999 (0..=5 are standard, 100000..=199999 custom), got {id}"
                    ),
                ));
            }
            Ok(id as u32)
        }
    }
}

/// Parse one ordinary control record: `(cc at controller value)`, `(pitch-bend at amount)`,
/// `(channel-aftertouch at pressure)`, `(poly-aftertouch at pitch pressure)` or
/// `(note-expression at pitch kind value)`.
pub(super) fn control_event_from_steel(
    value: &SteelVal,
    context: &str,
) -> SteelResult<ControlEvent> {
    let fields = list_items(value, context)?;
    let Some(tag_value) = fields.first() else {
        return Err(fail(
            ErrorKind::Generic,
            format!(
                "{context}: empty control event (expected cc, pitch-bend, channel-aftertouch, poly-aftertouch or note-expression)"
            ),
        ));
    };
    let tag = string_from_steel(tag_value, &format!("{context} tag"))?;
    match tag.as_str() {
        "cc" => {
            if fields.len() != 4 {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: cc event must be (cc at controller value), got {} field(s)",
                        fields.len()
                    ),
                ));
            }
            let at = parse_beat_at_least_zero(&fields[1], &format!("{context} time"))?;
            let controller = int_from_steel(&fields[2], &format!("{context} controller"))?;
            if !(0..=127).contains(&controller) {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: MIDI controller must be an integer in 0..=127, got {controller}"
                    ),
                ));
            }
            let value = int_from_steel(&fields[3], &format!("{context} value"))?;
            if !(0..=127).contains(&value) {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: MIDI controller value must be an integer in 0..=127, got {value}"
                    ),
                ));
            }
            Ok(ControlEvent {
                at,
                kind: ControlEventKind::ControlChange {
                    controller: controller as u8,
                    value: value as u8,
                },
            })
        }
        "pitch-bend" => {
            if fields.len() != 3 {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: pitch-bend event must be (pitch-bend at amount), got {} field(s)",
                        fields.len()
                    ),
                ));
            }
            let at = parse_beat_at_least_zero(&fields[1], &format!("{context} time"))?;
            let amount = in_range(
                finite_number(fields[2].clone(), &format!("{context} amount"))?,
                -1.0,
                1.0,
                &format!("{context} amount (-1.0..=1.0)"),
            )?;
            Ok(ControlEvent {
                at,
                kind: ControlEventKind::PitchBend { amount },
            })
        }
        "channel-aftertouch" => {
            if fields.len() != 3 {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: channel-aftertouch event must be (channel-aftertouch at pressure), got {} field(s)",
                        fields.len()
                    ),
                ));
            }
            let at = parse_beat_at_least_zero(&fields[1], &format!("{context} time"))?;
            let pressure = int_from_steel(&fields[2], &format!("{context} pressure"))?;
            if !(0..=127).contains(&pressure) {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: channel-aftertouch pressure must be an integer in 0..=127, got {pressure}"
                    ),
                ));
            }
            Ok(ControlEvent {
                at,
                kind: ControlEventKind::ChannelAftertouch {
                    pressure: pressure as u8,
                },
            })
        }
        "poly-aftertouch" => {
            if fields.len() != 4 {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: poly-aftertouch event must be (poly-aftertouch at pitch pressure), got {} field(s)",
                        fields.len()
                    ),
                ));
            }
            let at = parse_beat_at_least_zero(&fields[1], &format!("{context} time"))?;
            let pitch = pitch_from_steel(&fields[2])
                .map_err(|error| with_context(error, &format!("{context} pitch")))?;
            let pressure = int_from_steel(&fields[3], &format!("{context} pressure"))?;
            if !(0..=127).contains(&pressure) {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: poly-aftertouch pressure must be an integer in 0..=127, got {pressure}"
                    ),
                ));
            }
            Ok(ControlEvent {
                at,
                kind: ControlEventKind::PolyAftertouch {
                    pitch,
                    pressure: pressure as u8,
                },
            })
        }
        "note-expression" => {
            if fields.len() != 5 {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: note-expression event must be (note-expression at pitch kind value), got {} field(s)",
                        fields.len()
                    ),
                ));
            }
            let at = parse_beat_at_least_zero(&fields[1], &format!("{context} time"))?;
            let pitch = pitch_from_steel(&fields[2])
                .map_err(|error| with_context(error, &format!("{context} pitch")))?;
            let kind = parse_note_expression_kind(&fields[3], &format!("{context} kind"))?;
            let value = in_range(
                finite_number(fields[4].clone(), &format!("{context} value"))?,
                0.0,
                1.0,
                &format!("{context} value (normalized 0..=1)"),
            )?;
            Ok(ControlEvent {
                at,
                kind: ControlEventKind::NoteExpression { pitch, kind, value },
            })
        }
        other => Err(fail(
            ErrorKind::Generic,
            format!(
                "{context}: unknown control event `{other}` (expected cc, pitch-bend, channel-aftertouch, poly-aftertouch or note-expression)"
            ),
        )),
    }
}

pub(super) fn parse_event_list(events: SteelVal, context: &str) -> SteelResult<Vec<NoteEvent>> {
    let mut parsed = Vec::new();
    for (index, item) in list_items(&events, context)?.iter().enumerate() {
        parsed.push(note_event_from_steel(item, &format!("{context}[{index}]"))?);
    }
    Ok(parsed)
}

pub(super) fn parse_control_list(
    controls: SteelVal,
    context: &str,
) -> SteelResult<Vec<ControlEvent>> {
    let mut parsed = Vec::new();
    for (index, item) in list_items(&controls, context)?.iter().enumerate() {
        parsed.push(control_event_from_steel(
            item,
            &format!("{context}[{index}]"),
        )?);
    }
    Ok(parsed)
}
