//! Rust-implemented Scheme primitives for the DAW-shaped music model.
//!
//! All value construction and validation lives here. The Scheme prelude only wraps these
//! functions with ergonomic, higher-order signatures.

use steel::rerrs::{ErrorKind, SteelErr};
use steel::rvals::{FromSteelVal, SteelVal};
use steel::steel_vm::engine::Engine;
use steel::steel_vm::register_fn::RegisterFn;

use crate::music::{
    format_beat, parse_pitch_text, validate_bus_or_track_name, AudioClip, AudioEffect, Beat, Bus,
    ControlEvent, ControlEventKind, MidiClip, NoteEvent, ParamEvent, ParamEventKind, ParamTarget,
    Pattern, Session, SoundFontSource, SoundSource, Track, TrackKind, VstParamAssignment,
    VstParamRef, VstSource,
};
use crate::source::{parse_source_arg, SourceLocation};

type SteelResult<T> = Result<T, SteelErr>;

fn fail(kind: ErrorKind, message: impl Into<String>) -> SteelErr {
    SteelErr::new(kind, message.into())
}

/// Run a primitive closure with a leading Scheme source-span argument, storing the location
/// on constructed values and attaching the call-site span to any error it raises.
fn located<T>(
    source: &SteelVal,
    run: impl FnOnce(&Option<SourceLocation>) -> SteelResult<T>,
) -> SteelResult<T> {
    let (span, location) = parse_source_arg(source);
    match run(&location) {
        Ok(value) => Ok(value),
        Err(error) => Err(match span {
            Some(span) => error.with_span(span),
            None => error,
        }),
    }
}

fn type_error(context: &str, expected: &str, found: &SteelVal) -> SteelErr {
    fail(
        ErrorKind::TypeMismatch,
        format!("{context}: expected {expected}, got {}", describe(found)),
    )
}

fn describe(value: &SteelVal) -> String {
    let rendered = value.to_string();
    if rendered.chars().count() > 60 {
        format!("{}...", rendered.chars().take(60).collect::<String>())
    } else {
        rendered
    }
}

fn with_context(mut error: SteelErr, context: &str) -> SteelErr {
    error.prepend_message(&format!("{context}: "));
    error
}

/// Accept exact integers/rationals, and approximate floats with 6 decimal places.
fn beat_from_steel(value: &SteelVal, context: &str) -> SteelResult<Beat> {
    match value {
        SteelVal::IntV(number) => Ok(Beat::from_integer(*number as i64)),
        SteelVal::Rational(rational) => Ok(Beat::new(
            *rational.numer() as i64,
            *rational.denom() as i64,
        )),
        SteelVal::NumV(number) => {
            if !number.is_finite() {
                return Err(fail(
                    ErrorKind::Generic,
                    format!("{context}: beat value must be finite, got {number}"),
                ));
            }
            let scaled = (number * 1_000_000.0).round();
            if scaled.abs() > i64::MAX as f64 {
                return Err(fail(
                    ErrorKind::Generic,
                    format!("{context}: beat value {number} is too large"),
                ));
            }
            Ok(Beat::new(scaled as i64, 1_000_000))
        }
        other => Err(type_error(
            context,
            "a beat value (integer, rational or float)",
            other,
        )),
    }
}

fn float_from_steel(value: &SteelVal, context: &str) -> SteelResult<f64> {
    match value {
        SteelVal::NumV(number) => Ok(*number),
        SteelVal::IntV(number) => Ok(*number as f64),
        SteelVal::Rational(rational) => Ok(*rational.numer() as f64 / *rational.denom() as f64),
        other => Err(type_error(context, "a number", other)),
    }
}

fn int_from_steel(value: &SteelVal, context: &str) -> SteelResult<i64> {
    match value {
        SteelVal::IntV(number) => Ok(*number as i64),
        SteelVal::Rational(rational) if *rational.denom() == 1 => Ok(*rational.numer() as i64),
        SteelVal::NumV(number) if number.fract() == 0.0 && number.is_finite() => Ok(*number as i64),
        other => Err(type_error(context, "an integer", other)),
    }
}

fn string_from_steel(value: &SteelVal, context: &str) -> SteelResult<String> {
    match value {
        SteelVal::SymbolV(symbol) => Ok(symbol.as_str().to_string()),
        SteelVal::StringV(string) => Ok(string.as_str().to_string()),
        other => Err(type_error(context, "a symbol or string", other)),
    }
}

fn pitch_from_steel(value: &SteelVal) -> SteelResult<i32> {
    match value {
        SteelVal::IntV(number) => {
            let pitch = *number as i32;
            if (0..=127).contains(&pitch) {
                Ok(pitch)
            } else {
                Err(fail(
                    ErrorKind::Generic,
                    format!("note: MIDI pitch {pitch} is outside 0..=127"),
                ))
            }
        }
        SteelVal::SymbolV(symbol) => {
            parse_pitch_text(symbol.as_str()).map_err(|message| fail(ErrorKind::Generic, message))
        }
        SteelVal::StringV(string) => {
            parse_pitch_text(string.as_str()).map_err(|message| fail(ErrorKind::Generic, message))
        }
        other => Err(type_error(
            "note",
            "a MIDI number or note name such as c4, f#3, bb2",
            other,
        )),
    }
}

fn finite_number(value: SteelVal, context: &str) -> SteelResult<f64> {
    let number = float_from_steel(&value, context)?;
    if !number.is_finite() {
        return Err(fail(
            ErrorKind::Generic,
            format!("{context}: value must be finite, got {number}"),
        ));
    }
    Ok(number)
}

fn in_range(number: f64, min: f64, max: f64, context: &str) -> SteelResult<f64> {
    if (min..=max).contains(&number) {
        Ok(number)
    } else {
        Err(fail(
            ErrorKind::Generic,
            format!("{context}: {number} is outside {min}..={max}"),
        ))
    }
}

/// Convert a proper Scheme list (either `ListV` or a cons chain) into a vector.
fn list_items(value: &SteelVal, context: &str) -> SteelResult<Vec<SteelVal>> {
    match value {
        SteelVal::ListV(list) => Ok(list.into_iter().cloned().collect()),
        SteelVal::VectorV(vector) => Ok(vector.iter().cloned().collect()),
        SteelVal::Pair(_) => {
            let mut items = Vec::new();
            let mut current = value.clone();
            loop {
                match current {
                    SteelVal::Pair(pair) => {
                        items.push(pair.car());
                        current = pair.cdr();
                    }
                    SteelVal::ListV(list) => {
                        items.extend(list);
                        break;
                    }
                    other => return Err(type_error(context, "a proper list", &other)),
                }
            }
            Ok(items)
        }
        other => Err(type_error(context, "a list", other)),
    }
}

fn parse_beat_at_least_zero(value: &SteelVal, context: &str) -> SteelResult<Beat> {
    let beat = beat_from_steel(value, context)?;
    if beat < Beat::from_integer(0) {
        return Err(fail(
            ErrorKind::Generic,
            format!("{context}: value must not be negative, got {beat}"),
        ));
    }
    Ok(beat)
}

fn parse_positive_beat(value: &SteelVal, context: &str) -> SteelResult<Beat> {
    let beat = beat_from_steel(value, context)?;
    if beat <= Beat::from_integer(0) {
        return Err(fail(
            ErrorKind::Generic,
            format!("{context}: value must be positive, got {beat}"),
        ));
    }
    Ok(beat)
}

fn parse_effects(value: &SteelVal, context: &str) -> SteelResult<Vec<AudioEffect>> {
    let mut effects = Vec::new();
    for item in list_items(value, context)? {
        effects
            .push(AudioEffect::from_steelval(&item).map_err(|error| with_context(error, context))?);
    }
    Ok(effects)
}

fn parse_strip(gain: SteelVal, pan: SteelVal, context: &str) -> SteelResult<(f64, f64)> {
    let gain = in_range(
        finite_number(gain, context)?,
        0.0,
        2.0,
        &format!("{context} gain"),
    )?;
    let pan = in_range(
        finite_number(pan, context)?,
        -1.0,
        1.0,
        &format!("{context} pan"),
    )?;
    Ok((gain, pan))
}

fn checked_name(value: SteelVal, what: &str, function: &str) -> SteelResult<String> {
    let name = string_from_steel(&value, &format!("{function} {what} name"))?;
    validate_bus_or_track_name(&name, what).map_err(|message| fail(ErrorKind::Generic, message))?;
    Ok(name)
}

// ---------------------------------------------------------------------------
// Symbolic MIDI-like layer
// ---------------------------------------------------------------------------

/// Convert an exact beat into a Scheme number, preserving exact rationals when possible.
fn beat_to_steel(beat: Beat) -> SteelVal {
    let numer = *beat.numer();
    let denom = *beat.denom();
    if denom == 1 {
        if let Ok(value) = isize::try_from(numer) {
            return SteelVal::IntV(value);
        }
    }
    if let (Ok(n), Ok(d)) = (i32::try_from(numer), i32::try_from(denom)) {
        return SteelVal::Rational(num_rational::Rational32::new(n, d));
    }
    SteelVal::NumV(numer as f64 / denom as f64)
}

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
fn control_event_from_steel(value: &SteelVal, context: &str) -> SteelResult<ControlEvent> {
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

fn parse_event_list(events: SteelVal, context: &str) -> SteelResult<Vec<NoteEvent>> {
    let mut parsed = Vec::new();
    for (index, item) in list_items(&events, context)?.iter().enumerate() {
        parsed.push(note_event_from_steel(item, &format!("{context}[{index}]"))?);
    }
    Ok(parsed)
}

fn parse_control_list(controls: SteelVal, context: &str) -> SteelResult<Vec<ControlEvent>> {
    let mut parsed = Vec::new();
    for (index, item) in list_items(&controls, context)?.iter().enumerate() {
        parsed.push(control_event_from_steel(
            item,
            &format!("{context}[{index}]"),
        )?);
    }
    Ok(parsed)
}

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

// ---------------------------------------------------------------------------
// Clips
// ---------------------------------------------------------------------------

fn prim_midi_clip(
    origin: SteelVal,
    at: SteelVal,
    length: SteelVal,
    pattern: Pattern,
) -> SteelResult<MidiClip> {
    located(&origin, |source| {
        let at = parse_beat_at_least_zero(&at, "midi-clip start beat")?;
        let length = parse_positive_beat(&length, "midi-clip length (beats)")?;
        Ok(MidiClip {
            at,
            length,
            pattern,
            source: source.clone(),
        })
    })
}

/// `%audio-clip source at-seconds length-seconds path offset-seconds gain`.
/// Audio clips are placed on a real-time axis, independent of session tempo.
fn prim_audio_clip(
    origin: SteelVal,
    at_seconds: SteelVal,
    length_seconds: SteelVal,
    path: SteelVal,
    offset_seconds: SteelVal,
    gain: SteelVal,
) -> SteelResult<AudioClip> {
    located(&origin, |source| {
        let at_seconds = in_range(
            finite_number(at_seconds, "audio-clip start time (seconds)")?,
            0.0,
            86_400.0,
            "audio-clip start time (seconds)",
        )?;
        let length_seconds = finite_number(length_seconds, "audio-clip length (seconds)")?;
        if length_seconds <= 0.0 {
            return Err(fail(
                ErrorKind::Generic,
                format!("audio-clip length (seconds): must be positive, got {length_seconds}"),
            ));
        }
        in_range(length_seconds, 0.0, 86_400.0, "audio-clip length (seconds)")?;
        let source_path = string_from_steel(&path, "audio-clip source path")?;
        if source_path.trim().is_empty() {
            return Err(fail(
                ErrorKind::Generic,
                "audio-clip: source path must not be empty",
            ));
        }
        let offset_seconds = in_range(
            finite_number(offset_seconds, "audio-clip offset (seconds)")?,
            0.0,
            86_400.0,
            "audio-clip offset (seconds)",
        )?;
        let gain = in_range(
            finite_number(gain, "audio-clip gain")?,
            0.0,
            4.0,
            "audio-clip gain",
        )?;
        Ok(AudioClip {
            at_seconds,
            length_seconds,
            source: source_path,
            offset_seconds,
            gain,
            source_location: source.clone(),
        })
    })
}

// ---------------------------------------------------------------------------
// Sound sources and audio effects
// ---------------------------------------------------------------------------

fn prim_soundfont(
    origin: SteelVal,
    path: SteelVal,
    bank: SteelVal,
    program: SteelVal,
    gain: SteelVal,
) -> SteelResult<SoundSource> {
    located(&origin, |source| {
        let path = string_from_steel(&path, "soundfont path")?;
        if path.trim().is_empty() {
            return Err(fail(
                ErrorKind::Generic,
                "soundfont: path must not be empty",
            ));
        }
        let bank = int_from_steel(&bank, "soundfont bank")?;
        if !(0..=128).contains(&bank) {
            return Err(fail(
                ErrorKind::Generic,
                format!("soundfont: bank must be in 0..=128, got {bank}"),
            ));
        }
        let program = int_from_steel(&program, "soundfont program")?;
        if !(0..=127).contains(&program) {
            return Err(fail(
                ErrorKind::Generic,
                format!("soundfont: program must be in 0..=127, got {program}"),
            ));
        }
        let gain = in_range(
            finite_number(gain, "soundfont gain")?,
            0.0,
            2.0,
            "soundfont gain",
        )?;
        Ok(SoundSource::SoundFont(SoundFontSource {
            path,
            bank: bank as i32,
            program: program as i32,
            gain,
            source: source.clone(),
        }))
    })
}

/// A VST parameter reference is a non-negative integer ID or a non-empty name.
fn parse_vst_param_ref(value: &SteelVal, context: &str) -> SteelResult<VstParamRef> {
    match value {
        SteelVal::SymbolV(_) | SteelVal::StringV(_) => {
            let name = string_from_steel(value, context)?;
            if name.trim().is_empty() {
                return Err(fail(
                    ErrorKind::Generic,
                    format!("{context}: VST parameter name must not be empty"),
                ));
            }
            Ok(VstParamRef::Name(name))
        }
        _ => {
            let id = int_from_steel(value, &format!("{context} (parameter id or name)"))?;
            if id < 0 {
                return Err(fail(
                    ErrorKind::Generic,
                    format!("{context}: VST parameter id must not be negative, got {id}"),
                ));
            }
            let id = u32::try_from(id).map_err(|_| {
                fail(
                    ErrorKind::Generic,
                    format!("{context}: VST parameter id {id} is too large"),
                )
            })?;
            Ok(VstParamRef::Id(id))
        }
    }
}

/// `(%vst source path options)` where options are `(preset path)` and
/// `(param id-or-name value)`.
fn prim_vst(origin: SteelVal, path: SteelVal, options: SteelVal) -> SteelResult<SoundSource> {
    located(&origin, |source| {
        let path = string_from_steel(&path, "vst path")?;
        if path.trim().is_empty() {
            return Err(fail(
                ErrorKind::Generic,
                "vst: plugin path must not be empty",
            ));
        }
        let mut preset = None;
        let mut params: Vec<VstParamAssignment> = Vec::new();
        for (index, item) in list_items(&options, "vst options")?.iter().enumerate() {
            let context = format!("vst options[{index}]");
            let fields = list_items(item, &context)?;
            let Some(tag_value) = fields.first() else {
                return Err(fail(
                    ErrorKind::Generic,
                    format!("{context}: empty VST option (expected (preset path) or (param id-or-name value))"),
                ));
            };
            let tag = string_from_steel(tag_value, &format!("{context} tag"))?;
            match tag.as_str() {
                "preset" => {
                    if fields.len() != 2 {
                        return Err(fail(
                            ErrorKind::Generic,
                            format!(
                                "{context}: preset option must be (preset path), got {} field(s)",
                                fields.len()
                            ),
                        ));
                    }
                    if preset.is_some() {
                        return Err(fail(
                            ErrorKind::Generic,
                            format!("{context}: a VST source may reference only one preset"),
                        ));
                    }
                    let preset_path =
                        string_from_steel(&fields[1], &format!("{context} preset path"))?;
                    if preset_path.trim().is_empty() {
                        return Err(fail(
                            ErrorKind::Generic,
                            format!("{context}: preset path must not be empty"),
                        ));
                    }
                    preset = Some(preset_path);
                }
                "param" => {
                    if fields.len() != 3 {
                        return Err(fail(
                            ErrorKind::Generic,
                            format!(
                                "{context}: param option must be (param id-or-name value), got {} field(s)",
                                fields.len()
                            ),
                        ));
                    }
                    let param = parse_vst_param_ref(&fields[1], &format!("{context} parameter"))?;
                    let value = in_range(
                        finite_number(fields[2].clone(), &format!("{context} value"))?,
                        0.0,
                        1.0,
                        &format!("{context} value (normalized 0..=1)"),
                    )?;
                    if params.iter().any(|existing| existing.param == param) {
                        return Err(fail(
                            ErrorKind::Generic,
                            format!("{context}: duplicate VST parameter {}", param.summary()),
                        ));
                    }
                    params.push(VstParamAssignment { param, value });
                }
                other => {
                    return Err(fail(
                        ErrorKind::Generic,
                        format!(
                            "{context}: unknown VST option `{other}` (expected `preset` or `param`)"
                        ),
                    ))
                }
            }
        }
        Ok(SoundSource::Vst(VstSource {
            path,
            preset,
            params,
            source: source.clone(),
        }))
    })
}

/// `(%vst-parameters source path)` returns
/// `(id name unit min max default step-count automatable)` records for every parameter the
/// VST3 instrument exposes.
fn prim_vst_parameters(origin: SteelVal, path: SteelVal) -> SteelResult<SteelVal> {
    located(&origin, |_| {
        let path = string_from_steel(&path, "vst-parameters path")?;
        if path.trim().is_empty() {
            return Err(fail(
                ErrorKind::Generic,
                "vst-parameters: plugin path must not be empty",
            ));
        }
        let instrument = crate::vst::VstInstrument::load(
            std::path::Path::new(&path),
            crate::audio::DEFAULT_SAMPLE_RATE,
            120.0,
        )
        .map_err(|error| {
            fail(
                ErrorKind::Generic,
                format!("vst-parameters `{path}`: {error:#}"),
            )
        })?;
        let records: Vec<SteelVal> = instrument
            .parameters()
            .iter()
            .map(|parameter| {
                SteelVal::ListV(
                    vec![
                        SteelVal::IntV(parameter.id as isize),
                        SteelVal::StringV(parameter.name.clone().into()),
                        SteelVal::StringV(parameter.unit.clone().into()),
                        SteelVal::NumV(parameter.min),
                        SteelVal::NumV(parameter.max),
                        SteelVal::NumV(parameter.default),
                        SteelVal::IntV(parameter.step_count as isize),
                        SteelVal::BoolV(parameter.automatable),
                    ]
                    .into(),
                )
            })
            .collect();
        Ok(SteelVal::ListV(records.into()))
    })
}

/// `(%vst-note-expressions source path)` returns raw discovery records:
/// `(type-id title short-title unit min max default step-count bipolar one-shot absolute)`.
/// The prelude maps type IDs to readable standard names where possible.
fn prim_vst_note_expressions(origin: SteelVal, path: SteelVal) -> SteelResult<SteelVal> {
    located(&origin, |_| {
        let path = string_from_steel(&path, "vst-note-expressions path")?;
        if path.trim().is_empty() {
            return Err(fail(
                ErrorKind::Generic,
                "vst-note-expressions: plugin path must not be empty",
            ));
        }
        let instrument = crate::vst::VstInstrument::load(
            std::path::Path::new(&path),
            crate::audio::DEFAULT_SAMPLE_RATE,
            120.0,
        )
        .map_err(|error| {
            fail(
                ErrorKind::Generic,
                format!("vst-note-expressions `{path}`: {error:#}"),
            )
        })?;
        let records: Vec<SteelVal> = instrument
            .note_expressions()
            .iter()
            .map(|expression| {
                SteelVal::ListV(
                    vec![
                        SteelVal::IntV(expression.kind as isize),
                        SteelVal::StringV(expression.title.clone().into()),
                        SteelVal::StringV(expression.short_title.clone().into()),
                        SteelVal::StringV(expression.units.clone().into()),
                        SteelVal::NumV(expression.min),
                        SteelVal::NumV(expression.max),
                        SteelVal::NumV(expression.default_value),
                        SteelVal::IntV(expression.step_count as isize),
                        SteelVal::BoolV(expression.is_bipolar),
                        SteelVal::BoolV(expression.is_one_shot),
                        SteelVal::BoolV(expression.is_absolute),
                    ]
                    .into(),
                )
            })
            .collect();
        Ok(SteelVal::ListV(records.into()))
    })
}

fn prim_audio_delay(time: SteelVal, feedback: SteelVal, mix: SteelVal) -> SteelResult<AudioEffect> {
    let time = in_range(
        finite_number(time, "audio-delay time")?,
        0.001,
        5.0,
        "audio-delay time (seconds)",
    )?;
    let feedback = in_range(
        finite_number(feedback, "audio-delay feedback")?,
        0.0,
        0.95,
        "audio-delay feedback",
    )?;
    let mix = in_range(
        finite_number(mix, "audio-delay mix")?,
        0.0,
        1.0,
        "audio-delay mix",
    )?;
    Ok(AudioEffect::Delay {
        time,
        feedback,
        mix,
    })
}

fn prim_audio_reverb(
    room_size: SteelVal,
    decay: SteelVal,
    damping: SteelVal,
    mix: SteelVal,
) -> SteelResult<AudioEffect> {
    let room_size = in_range(
        finite_number(room_size, "audio-reverb room size")?,
        5.0,
        50.0,
        "audio-reverb room size (meters)",
    )?;
    let decay = in_range(
        finite_number(decay, "audio-reverb decay")?,
        0.05,
        15.0,
        "audio-reverb decay (seconds)",
    )?;
    let damping = in_range(
        finite_number(damping, "audio-reverb damping")?,
        0.0,
        1.0,
        "audio-reverb damping",
    )?;
    let mix = in_range(
        finite_number(mix, "audio-reverb mix")?,
        0.0,
        1.0,
        "audio-reverb mix",
    )?;
    Ok(AudioEffect::Reverb {
        room_size,
        decay,
        damping,
        mix,
    })
}

fn prim_audio_lowpass(cutoff: SteelVal, q: SteelVal) -> SteelResult<AudioEffect> {
    let cutoff = in_range(
        finite_number(cutoff, "audio-lowpass cutoff")?,
        20.0,
        20_000.0,
        "audio-lowpass cutoff (Hz)",
    )?;
    let q = in_range(
        finite_number(q, "audio-lowpass q")?,
        0.1,
        20.0,
        "audio-lowpass q",
    )?;
    Ok(AudioEffect::Lowpass { cutoff, q })
}

fn prim_audio_highpass(cutoff: SteelVal, q: SteelVal) -> SteelResult<AudioEffect> {
    let cutoff = in_range(
        finite_number(cutoff, "audio-highpass cutoff")?,
        20.0,
        20_000.0,
        "audio-highpass cutoff (Hz)",
    )?;
    let q = in_range(
        finite_number(q, "audio-highpass q")?,
        0.1,
        20.0,
        "audio-highpass q",
    )?;
    Ok(AudioEffect::Highpass { cutoff, q })
}

fn parse_eq_params(
    frequency: SteelVal,
    q: SteelVal,
    gain_db: SteelVal,
    name: &str,
) -> SteelResult<(f64, f64, f64)> {
    let frequency = in_range(
        finite_number(frequency, &format!("{name} frequency"))?,
        20.0,
        20_000.0,
        &format!("{name} frequency (Hz)"),
    )?;
    let q = in_range(
        finite_number(q, &format!("{name} q"))?,
        0.1,
        20.0,
        &format!("{name} q"),
    )?;
    let gain_db = in_range(
        finite_number(gain_db, &format!("{name} gain"))?,
        -24.0,
        24.0,
        &format!("{name} gain (dB)"),
    )?;
    Ok((frequency, q, gain_db))
}

fn prim_audio_bell(
    frequency: SteelVal,
    q: SteelVal,
    gain_db: SteelVal,
) -> SteelResult<AudioEffect> {
    let (frequency, q, gain_db) = parse_eq_params(frequency, q, gain_db, "audio-bell")?;
    Ok(AudioEffect::Bell {
        frequency,
        q,
        gain_db,
    })
}

fn prim_audio_low_shelf(
    frequency: SteelVal,
    q: SteelVal,
    gain_db: SteelVal,
) -> SteelResult<AudioEffect> {
    let (frequency, q, gain_db) = parse_eq_params(frequency, q, gain_db, "audio-low-shelf")?;
    Ok(AudioEffect::LowShelf {
        frequency,
        q,
        gain_db,
    })
}

fn prim_audio_high_shelf(
    frequency: SteelVal,
    q: SteelVal,
    gain_db: SteelVal,
) -> SteelResult<AudioEffect> {
    let (frequency, q, gain_db) = parse_eq_params(frequency, q, gain_db, "audio-high-shelf")?;
    Ok(AudioEffect::HighShelf {
        frequency,
        q,
        gain_db,
    })
}

fn prim_audio_saturate(drive: SteelVal, mix: SteelVal) -> SteelResult<AudioEffect> {
    let drive = in_range(
        finite_number(drive, "audio-saturate drive")?,
        1.0,
        10.0,
        "audio-saturate drive",
    )?;
    let mix = in_range(
        finite_number(mix, "audio-saturate mix")?,
        0.0,
        1.0,
        "audio-saturate mix",
    )?;
    Ok(AudioEffect::Saturate { drive, mix })
}

fn prim_audio_chorus(rate: SteelVal, depth: SteelVal, mix: SteelVal) -> SteelResult<AudioEffect> {
    let rate = in_range(
        finite_number(rate, "audio-chorus rate")?,
        0.05,
        5.0,
        "audio-chorus rate (Hz)",
    )?;
    let depth = in_range(
        finite_number(depth, "audio-chorus depth")?,
        0.001,
        0.05,
        "audio-chorus depth (seconds)",
    )?;
    let mix = in_range(
        finite_number(mix, "audio-chorus mix")?,
        0.0,
        1.0,
        "audio-chorus mix",
    )?;
    Ok(AudioEffect::Chorus { rate, depth, mix })
}

fn prim_audio_gain(gain_db: SteelVal) -> SteelResult<AudioEffect> {
    let gain_db = in_range(
        finite_number(gain_db, "audio-gain gain")?,
        -48.0,
        24.0,
        "audio-gain gain (dB)",
    )?;
    Ok(AudioEffect::Gain { gain_db })
}

fn prim_audio_limiter(attack: SteelVal, release: SteelVal) -> SteelResult<AudioEffect> {
    let attack = in_range(
        finite_number(attack, "audio-limiter attack")?,
        0.001,
        0.5,
        "audio-limiter attack (seconds)",
    )?;
    let release = in_range(
        finite_number(release, "audio-limiter release")?,
        0.01,
        5.0,
        "audio-limiter release (seconds)",
    )?;
    Ok(AudioEffect::Limiter { attack, release })
}

// ---------------------------------------------------------------------------
// Tracks, buses and sessions
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn prim_midi_track(
    origin: SteelVal,
    name: SteelVal,
    sound_source: SoundSource,
    clips: SteelVal,
    bus: SteelVal,
    fx: SteelVal,
    gain: SteelVal,
    pan: SteelVal,
) -> SteelResult<Track> {
    located(&origin, |source| {
        let name = checked_name(name, "track", "midi-track")?;
        let bus = string_from_steel(&bus, "midi-track bus")?;
        validate_bus_or_track_name(&bus, "route")
            .map_err(|message| fail(ErrorKind::Generic, format!("midi-track: {message}")))?;
        let mut parsed_clips = Vec::new();
        for item in list_items(&clips, "midi-track clips")? {
            parsed_clips.push(
                MidiClip::from_steelval(&item)
                    .map_err(|error| with_context(error, "midi-track clips"))?,
            );
        }
        let fx = parse_effects(&fx, "midi-track fx")?;
        let (gain, pan) = parse_strip(gain, pan, &format!("midi-track `{name}`"))?;
        Ok(Track {
            name,
            kind: TrackKind::Midi {
                source: sound_source,
                clips: parsed_clips,
            },
            bus,
            fx,
            gain,
            pan,
            source: source.clone(),
        })
    })
}

fn prim_audio_track(
    origin: SteelVal,
    name: SteelVal,
    clips: SteelVal,
    bus: SteelVal,
    fx: SteelVal,
    gain: SteelVal,
    pan: SteelVal,
) -> SteelResult<Track> {
    located(&origin, |source| {
        let name = checked_name(name, "track", "audio-track")?;
        let bus = string_from_steel(&bus, "audio-track bus")?;
        validate_bus_or_track_name(&bus, "route")
            .map_err(|message| fail(ErrorKind::Generic, format!("audio-track: {message}")))?;
        let mut parsed_clips = Vec::new();
        for item in list_items(&clips, "audio-track clips")? {
            parsed_clips.push(
                AudioClip::from_steelval(&item)
                    .map_err(|error| with_context(error, "audio-track clips"))?,
            );
        }
        let fx = parse_effects(&fx, "audio-track fx")?;
        let (gain, pan) = parse_strip(gain, pan, &format!("audio-track `{name}`"))?;
        Ok(Track {
            name,
            kind: TrackKind::Audio {
                clips: parsed_clips,
            },
            bus,
            fx,
            gain,
            pan,
            source: source.clone(),
        })
    })
}

fn prim_bus(
    origin: SteelVal,
    name: SteelVal,
    parent: SteelVal,
    fx: SteelVal,
    gain: SteelVal,
    pan: SteelVal,
) -> SteelResult<Bus> {
    located(&origin, |source| {
        let name = checked_name(name, "bus", "bus")?;
        let parent = string_from_steel(&parent, "bus parent")?;
        validate_bus_or_track_name(&parent, "route")
            .map_err(|message| fail(ErrorKind::Generic, format!("bus: {message}")))?;
        let fx = parse_effects(&fx, "bus fx")?;
        let (gain, pan) = parse_strip(gain, pan, &format!("bus `{name}`"))?;
        Ok(Bus {
            name,
            parent,
            fx,
            gain,
            pan,
            source: source.clone(),
        })
    })
}

fn parse_param_target(value: &SteelVal, context: &str) -> SteelResult<ParamTarget> {
    let fields = list_items(value, context)?;
    if fields.len() < 3 {
        return Err(fail(
            ErrorKind::Generic,
            format!(
                "{context}: parameter target must be (track|bus name gain|pan), \
                 (track|bus name fx index param), (track name source param id-or-name) \
                 or (master fx index param); got {} field(s)",
                fields.len()
            ),
        ));
    }
    let owner = string_from_steel(&fields[0], &format!("{context} target owner"))?;
    let parse_index = |field: &SteelVal| -> SteelResult<usize> {
        let index = int_from_steel(field, &format!("{context} effect index"))?;
        if index < 0 {
            return Err(fail(
                ErrorKind::Generic,
                format!("{context}: effect index must not be negative, got {index}"),
            ));
        }
        usize::try_from(index).map_err(|_| {
            fail(
                ErrorKind::Generic,
                format!("{context}: effect index {index} is too large"),
            )
        })
    };
    let parse_param_name = |field: &SteelVal| -> SteelResult<String> {
        let param = string_from_steel(field, &format!("{context} parameter name"))?;
        if param.trim().is_empty() {
            return Err(fail(
                ErrorKind::Generic,
                format!("{context}: parameter name must not be empty"),
            ));
        }
        Ok(param)
    };

    match (owner.as_str(), fields.len()) {
        ("master", 4) => {
            let kind = string_from_steel(&fields[1], &format!("{context} target kind"))?;
            if kind != "fx" {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: master target must be (master fx index param), got `{kind}`"
                    ),
                ));
            }
            let index = parse_index(&fields[2])?;
            let param = parse_param_name(&fields[3])?;
            Ok(ParamTarget::MasterFx { index, param })
        }
        ("track" | "bus", 3) => {
            let name = string_from_steel(&fields[1], &format!("{context} target name"))?;
            validate_bus_or_track_name(&name, "route")
                .map_err(|message| fail(ErrorKind::Generic, format!("{context}: {message}")))?;
            let param = string_from_steel(&fields[2], &format!("{context} target parameter"))?;
            match (owner.as_str(), param.as_str()) {
                ("track", "gain") => Ok(ParamTarget::TrackGain(name)),
                ("track", "pan") => Ok(ParamTarget::TrackPan(name)),
                ("bus", "gain") => Ok(ParamTarget::BusGain(name)),
                ("bus", "pan") => Ok(ParamTarget::BusPan(name)),
                _ => Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: unsupported parameter target `{owner} {name} {param}`; \
                         use track/bus gain/pan or an fx target"
                    ),
                )),
            }
        }
        ("track" | "bus", 5) => {
            let name = string_from_steel(&fields[1], &format!("{context} target name"))?;
            validate_bus_or_track_name(&name, "route")
                .map_err(|message| fail(ErrorKind::Generic, format!("{context}: {message}")))?;
            let kind = string_from_steel(&fields[2], &format!("{context} target kind"))?;
            match kind.as_str() {
                "fx" => {
                    let index = parse_index(&fields[3])?;
                    let param = parse_param_name(&fields[4])?;
                    if owner == "track" {
                        Ok(ParamTarget::TrackFx { name, index, param })
                    } else {
                        Ok(ParamTarget::BusFx { name, index, param })
                    }
                }
                "source" if owner == "track" => {
                    let subkind =
                        string_from_steel(&fields[3], &format!("{context} source parameter kind"))?;
                    if subkind != "param" {
                        return Err(fail(
                            ErrorKind::Generic,
                            format!(
                                "{context}: target must be (track name source param id-or-name), got source `{subkind}`"
                            ),
                        ));
                    }
                    let param = parse_vst_param_ref(&fields[4], &format!("{context} VST parameter"))?;
                    Ok(ParamTarget::TrackSourceParam { name, param })
                }
                other => Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: unsupported parameter target kind `{other}` for `{owner}`; \
                         expected (track|bus name fx index param) or (track name source param id-or-name)"
                    ),
                )),
            }
        }
        _ => Err(fail(
            ErrorKind::Generic,
            format!(
                "{context}: unsupported parameter target `{owner}` with {} field(s); \
                 expected (track|bus name gain|pan), (track|bus name fx index param), \
                 (track name source param id-or-name) or (master fx index param)",
                fields.len()
            ),
        )),
    }
}

fn parse_param_value(target: &ParamTarget, value: &SteelVal, context: &str) -> SteelResult<f64> {
    let number = finite_number(value.clone(), context)?;
    if let Some((min, max)) = target.value_range() {
        if !(min..=max).contains(&number) {
            return Err(fail(
                ErrorKind::Generic,
                format!(
                    "{context}: value {number} is outside {min}..={max} for {}",
                    target.summary()
                ),
            ));
        }
    }
    Ok(number)
}

fn parse_param_event(item: &SteelVal, index: usize) -> SteelResult<ParamEvent> {
    let context = format!("automation[{index}]");
    let fields = list_items(item, &context)?;
    let Some(tag_value) = fields.first() else {
        return Err(fail(
            ErrorKind::Generic,
            format!("{context}: empty automation event"),
        ));
    };
    let tag = string_from_steel(tag_value, &format!("{context} tag"))?;
    match tag.as_str() {
        "param" => {
            if fields.len() != 4 {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: param event must be (param at target value), got {} field(s)",
                        fields.len()
                    ),
                ));
            }
            let at = parse_beat_at_least_zero(&fields[1], &format!("{context} time"))?;
            let target = parse_param_target(&fields[2], &format!("{context} target"))?;
            let value = parse_param_value(&target, &fields[3], &format!("{context} value"))?;
            Ok(ParamEvent {
                target,
                kind: ParamEventKind::Step { at, value },
            })
        }
        "ramp" => {
            if fields.len() != 6 {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: ramp event must be (ramp start end target from to), got {} field(s)",
                        fields.len()
                    ),
                ));
            }
            let start = parse_beat_at_least_zero(&fields[1], &format!("{context} start"))?;
            let end = parse_beat_at_least_zero(&fields[2], &format!("{context} end"))?;
            if end <= start {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: ramp end ({}) must be greater than start ({})",
                        format_beat(end),
                        format_beat(start)
                    ),
                ));
            }
            let target = parse_param_target(&fields[3], &format!("{context} target"))?;
            let from = parse_param_value(&target, &fields[4], &format!("{context} from"))?;
            let to = parse_param_value(&target, &fields[5], &format!("{context} to"))?;
            Ok(ParamEvent {
                target,
                kind: ParamEventKind::Ramp {
                    start,
                    end,
                    from,
                    to,
                },
            })
        }
        other => Err(fail(
            ErrorKind::Generic,
            format!("{context}: unknown automation event `{other}` (expected `param` or `ramp`)"),
        )),
    }
}

fn parse_automation(value: &SteelVal, context: &str) -> SteelResult<Vec<ParamEvent>> {
    let mut parsed = Vec::new();
    for (index, item) in list_items(value, context)?.iter().enumerate() {
        parsed.push(parse_param_event(item, index)?);
    }
    Ok(parsed)
}

/// `(%check-param-event source at target value)` validates a step event; the Scheme
/// `param-event` helper returns the tagged plain list.
fn prim_check_param_event(
    origin: SteelVal,
    at: SteelVal,
    target: SteelVal,
    value: SteelVal,
) -> SteelResult<SteelVal> {
    located(&origin, |_| {
        let record =
            SteelVal::ListV(vec![SteelVal::SymbolV("param".into()), at, target, value].into());
        parse_param_event(&record, 0)?;
        Ok(SteelVal::Void)
    })
}

/// `(%check-param-ramp source start end target from to)` validates a ramp event.
fn prim_check_param_ramp(
    origin: SteelVal,
    start: SteelVal,
    end: SteelVal,
    target: SteelVal,
    from: SteelVal,
    to: SteelVal,
) -> SteelResult<SteelVal> {
    located(&origin, |_| {
        let record = SteelVal::ListV(
            vec![
                SteelVal::SymbolV("ramp".into()),
                start,
                end,
                target,
                from,
                to,
            ]
            .into(),
        );
        parse_param_event(&record, 0)?;
        Ok(SteelVal::Void)
    })
}

fn prim_session(
    origin: SteelVal,
    tempo: SteelVal,
    master_fx: SteelVal,
    buses: SteelVal,
    tracks: SteelVal,
    automation: SteelVal,
) -> SteelResult<Session> {
    located(&origin, |source| {
        let tempo = in_range(
            finite_number(tempo, "session tempo")?,
            20.0,
            400.0,
            "session tempo (BPM)",
        )?;
        let master_fx = parse_effects(&master_fx, "session master fx")?;
        let mut parsed_buses = Vec::new();
        for item in list_items(&buses, "session buses")? {
            parsed_buses.push(
                Bus::from_steelval(&item).map_err(|error| with_context(error, "session buses"))?,
            );
        }
        let mut parsed_tracks = Vec::new();
        for item in list_items(&tracks, "session tracks")? {
            parsed_tracks.push(
                Track::from_steelval(&item)
                    .map_err(|error| with_context(error, "session tracks"))?,
            );
        }
        let automation = parse_automation(&automation, "session automation")?;
        Ok(Session {
            tempo,
            master_fx,
            buses: parsed_buses,
            tracks: parsed_tracks,
            automation,
            source: source.clone(),
        })
    })
}

/// Register every Rust primitive into a fresh Steel engine.
pub fn register(engine: &mut Engine) {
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

    engine.register_fn("%midi-clip", prim_midi_clip);
    engine.register_fn("%audio-clip", prim_audio_clip);
    engine.register_fn("%soundfont", prim_soundfont);
    engine.register_fn("%vst", prim_vst);
    engine.register_fn("%vst-parameters", prim_vst_parameters);
    engine.register_fn("%vst-note-expressions", prim_vst_note_expressions);

    engine.register_fn("%audio-delay", prim_audio_delay);
    engine.register_fn("%audio-reverb", prim_audio_reverb);
    engine.register_fn("%audio-lowpass", prim_audio_lowpass);
    engine.register_fn("%audio-highpass", prim_audio_highpass);
    engine.register_fn("%audio-bell", prim_audio_bell);
    engine.register_fn("%audio-low-shelf", prim_audio_low_shelf);
    engine.register_fn("%audio-high-shelf", prim_audio_high_shelf);
    engine.register_fn("%audio-saturate", prim_audio_saturate);
    engine.register_fn("%audio-chorus", prim_audio_chorus);
    engine.register_fn("%audio-gain", prim_audio_gain);
    engine.register_fn("%audio-limiter", prim_audio_limiter);

    engine.register_fn("%midi-track", prim_midi_track);
    engine.register_fn("%audio-track", prim_audio_track);
    engine.register_fn("%bus", prim_bus);
    engine.register_fn("%check-param-event", prim_check_param_event);
    engine.register_fn("%check-param-ramp", prim_check_param_ramp);
    engine.register_fn("%session", prim_session);
}
