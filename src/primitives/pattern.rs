use steel::rerrs::ErrorKind;
use steel::rvals::SteelVal;
use steel::steel_vm::engine::Engine;
use steel::steel_vm::register_fn::RegisterFn;

use crate::music::{format_beat, Beat, ControlEvent, ControlEventKind, NoteEvent, Pattern};

use super::convert::{
    beat_to_steel, fail, located, parse_beat_at_least_zero, pitch_from_steel, with_context,
    SteelResult,
};
use super::event::{control_event_from_steel, parse_control_list, parse_event_list};

fn build_pattern(
    events: Vec<NoteEvent>,
    controls: Vec<ControlEvent>,
    span: Beat,
    context: &str,
) -> SteelResult<Pattern> {
    if span < Beat::from_integer(0) {
        return Err(fail(
            ErrorKind::Generic,
            format!(
                "{context}: span must not be negative, got {}",
                format_beat(span)
            ),
        ));
    }
    if let Some(event) = events.iter().find(|event| event.end() > span) {
        return Err(fail(
            ErrorKind::Generic,
            format!(
                "{context}: an event ending at beat {} exceeds the pattern span {}",
                format_beat(event.end()),
                format_beat(span)
            ),
        ));
    }
    if let Some(control) = controls.iter().find(|control| control.at > span) {
        return Err(fail(
            ErrorKind::Generic,
            format!(
                "{context}: a control event at beat {} exceeds the pattern span {}",
                format_beat(control.at),
                format_beat(span)
            ),
        ));
    }
    Ok(Pattern {
        events,
        controls,
        span,
    })
}

/// `(%make-pattern source events controls span)`: the single core constructor for Pattern.
/// A false span means "auto": the maximum of note ends and control times.
fn prim_make_pattern(
    source: SteelVal,
    events: SteelVal,
    controls: SteelVal,
    span: SteelVal,
) -> SteelResult<Pattern> {
    located(&source, |_| {
        let events = parse_event_list(events, "pattern events")?;
        let controls = parse_control_list(controls, "pattern controls")?;
        let span = match &span {
            SteelVal::BoolV(false) | SteelVal::Void => {
                let note_span = events
                    .iter()
                    .map(NoteEvent::end)
                    .max()
                    .unwrap_or_else(|| Beat::from_integer(0));
                let control_span = controls
                    .iter()
                    .map(|control| control.at)
                    .max()
                    .unwrap_or_else(|| Beat::from_integer(0));
                note_span.max(control_span)
            }
            _ => parse_beat_at_least_zero(&span, "pattern span")?,
        };
        build_pattern(events, controls, span, "pattern")
    })
}

fn prim_pattern_events(pattern: Pattern) -> SteelVal {
    let events: Vec<SteelVal> = pattern
        .events
        .iter()
        .map(|event| {
            SteelVal::ListV(
                vec![
                    beat_to_steel(event.start),
                    beat_to_steel(event.duration),
                    SteelVal::IntV(event.pitch as isize),
                    SteelVal::IntV(event.velocity as isize),
                ]
                .into(),
            )
        })
        .collect();
    SteelVal::ListV(events.into())
}

/// Raw control records use integer tags so the Scheme standard library can attach its own
/// interned symbols without Rust constructing non-canonical symbols:
/// `(0 at controller value)` CC, `(1 at amount)` pitch bend, `(2 at pressure)` channel
/// aftertouch, `(3 at pitch pressure)` poly aftertouch, `(4 at pitch kind-id value)`
/// VST3 note expression.
fn prim_pattern_controls(pattern: Pattern) -> SteelVal {
    let controls: Vec<SteelVal> = pattern
        .controls
        .iter()
        .map(|control| match &control.kind {
            ControlEventKind::ControlChange { controller, value } => SteelVal::ListV(
                vec![
                    SteelVal::IntV(0),
                    beat_to_steel(control.at),
                    SteelVal::IntV(*controller as isize),
                    SteelVal::IntV(*value as isize),
                ]
                .into(),
            ),
            ControlEventKind::PitchBend { amount } => SteelVal::ListV(
                vec![
                    SteelVal::IntV(1),
                    beat_to_steel(control.at),
                    SteelVal::NumV(*amount),
                ]
                .into(),
            ),
            ControlEventKind::ChannelAftertouch { pressure } => SteelVal::ListV(
                vec![
                    SteelVal::IntV(2),
                    beat_to_steel(control.at),
                    SteelVal::IntV(*pressure as isize),
                ]
                .into(),
            ),
            ControlEventKind::PolyAftertouch { pitch, pressure } => SteelVal::ListV(
                vec![
                    SteelVal::IntV(3),
                    beat_to_steel(control.at),
                    SteelVal::IntV(*pitch as isize),
                    SteelVal::IntV(*pressure as isize),
                ]
                .into(),
            ),
            ControlEventKind::NoteExpression { pitch, kind, value } => SteelVal::ListV(
                vec![
                    SteelVal::IntV(4),
                    beat_to_steel(control.at),
                    SteelVal::IntV(*pitch as isize),
                    SteelVal::IntV(*kind as isize),
                    SteelVal::NumV(*value),
                ]
                .into(),
            ),
        })
        .collect();
    SteelVal::ListV(controls.into())
}

fn prim_pattern_span(pattern: Pattern) -> SteelVal {
    beat_to_steel(pattern.span)
}

/// `(%check-cc source at controller value)` validates one CC record; the Scheme `cc` helper
/// returns the tagged plain list.
fn prim_check_cc(
    source: SteelVal,
    at: SteelVal,
    controller: SteelVal,
    value: SteelVal,
) -> SteelResult<SteelVal> {
    located(&source, |_| {
        let record =
            SteelVal::ListV(vec![SteelVal::SymbolV("cc".into()), at, controller, value].into());
        control_event_from_steel(&record, "cc event")?;
        Ok(SteelVal::Void)
    })
}

/// `(%check-pitch-bend source at amount)` validates one pitch-bend record.
fn prim_check_pitch_bend(
    source: SteelVal,
    at: SteelVal,
    amount: SteelVal,
) -> SteelResult<SteelVal> {
    located(&source, |_| {
        let record =
            SteelVal::ListV(vec![SteelVal::SymbolV("pitch-bend".into()), at, amount].into());
        control_event_from_steel(&record, "pitch-bend event")?;
        Ok(SteelVal::Void)
    })
}

fn prim_check_channel_aftertouch(
    source: SteelVal,
    at: SteelVal,
    pressure: SteelVal,
) -> SteelResult<SteelVal> {
    located(&source, |_| {
        let record = SteelVal::ListV(
            vec![SteelVal::SymbolV("channel-aftertouch".into()), at, pressure].into(),
        );
        control_event_from_steel(&record, "channel-aftertouch event")?;
        Ok(SteelVal::Void)
    })
}

fn prim_check_poly_aftertouch(
    source: SteelVal,
    at: SteelVal,
    pitch: SteelVal,
    pressure: SteelVal,
) -> SteelResult<SteelVal> {
    located(&source, |_| {
        let record = SteelVal::ListV(
            vec![
                SteelVal::SymbolV("poly-aftertouch".into()),
                at,
                pitch,
                pressure,
            ]
            .into(),
        );
        control_event_from_steel(&record, "poly-aftertouch event")?;
        Ok(SteelVal::Void)
    })
}

fn prim_check_note_expression(
    source: SteelVal,
    at: SteelVal,
    pitch: SteelVal,
    kind: SteelVal,
    value: SteelVal,
) -> SteelResult<SteelVal> {
    located(&source, |_| {
        let record = SteelVal::ListV(
            vec![
                SteelVal::SymbolV("note-expression".into()),
                at,
                pitch,
                kind,
                value,
            ]
            .into(),
        );
        control_event_from_steel(&record, "note-expression event")?;
        Ok(SteelVal::Void)
    })
}

/// `(%pitch-number source pitch)` normalizes a MIDI number or note-name symbol to 0..=127.
fn prim_pitch_number(source: SteelVal, pitch: SteelVal) -> SteelResult<SteelVal> {
    located(&source, |_| {
        let number =
            pitch_from_steel(&pitch).map_err(|error| with_context(error, "pitch-number"))?;
        Ok(SteelVal::IntV(number as isize))
    })
}

pub(super) fn register(engine: &mut Engine) {
    engine.register_fn("%make-pattern", prim_make_pattern);
    engine.register_fn("%pattern-events", prim_pattern_events);
    engine.register_fn("%pattern-controls", prim_pattern_controls);
    engine.register_fn("%pattern-span", prim_pattern_span);
    engine.register_fn("%check-cc", prim_check_cc);
    engine.register_fn("%check-pitch-bend", prim_check_pitch_bend);
    engine.register_fn("%check-channel-aftertouch", prim_check_channel_aftertouch);
    engine.register_fn("%check-poly-aftertouch", prim_check_poly_aftertouch);
    engine.register_fn("%check-note-expression", prim_check_note_expression);
    engine.register_fn("%pitch-number", prim_pitch_number);
}
