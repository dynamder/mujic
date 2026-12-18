use steel::rerrs::{ErrorKind, SteelErr};
use steel::rvals::SteelVal;

use crate::music::{parse_pitch_text, Beat};
use crate::source::{parse_source_arg, SourceLocation};

pub(super) type SteelResult<T> = Result<T, SteelErr>;

pub(super) fn fail(kind: ErrorKind, message: impl Into<String>) -> SteelErr {
    SteelErr::new(kind, message.into())
}

/// Run a primitive closure with a leading Scheme source-span argument, storing the location
/// on constructed values and attaching the call-site span to any error it raises.
pub(super) fn located<T>(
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

pub(super) fn type_error(context: &str, expected: &str, found: &SteelVal) -> SteelErr {
    fail(
        ErrorKind::TypeMismatch,
        format!("{context}: expected {expected}, got {}", describe(found)),
    )
}

pub(super) fn describe(value: &SteelVal) -> String {
    let rendered = value.to_string();
    if rendered.chars().count() > 60 {
        format!("{}...", rendered.chars().take(60).collect::<String>())
    } else {
        rendered
    }
}

pub(super) fn with_context(mut error: SteelErr, context: &str) -> SteelErr {
    error.prepend_message(&format!("{context}: "));
    error
}

/// Accept exact integers/rationals, and approximate floats with 6 decimal places.
pub(super) fn beat_from_steel(value: &SteelVal, context: &str) -> SteelResult<Beat> {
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

pub(super) fn float_from_steel(value: &SteelVal, context: &str) -> SteelResult<f64> {
    match value {
        SteelVal::NumV(number) => Ok(*number),
        SteelVal::IntV(number) => Ok(*number as f64),
        SteelVal::Rational(rational) => Ok(*rational.numer() as f64 / *rational.denom() as f64),
        other => Err(type_error(context, "a number", other)),
    }
}

pub(super) fn int_from_steel(value: &SteelVal, context: &str) -> SteelResult<i64> {
    match value {
        SteelVal::IntV(number) => Ok(*number as i64),
        SteelVal::Rational(rational) if *rational.denom() == 1 => Ok(*rational.numer() as i64),
        SteelVal::NumV(number) if number.fract() == 0.0 && number.is_finite() => Ok(*number as i64),
        other => Err(type_error(context, "an integer", other)),
    }
}

pub(super) fn string_from_steel(value: &SteelVal, context: &str) -> SteelResult<String> {
    match value {
        SteelVal::SymbolV(symbol) => Ok(symbol.as_str().to_string()),
        SteelVal::StringV(string) => Ok(string.as_str().to_string()),
        other => Err(type_error(context, "a symbol or string", other)),
    }
}

pub(super) fn pitch_from_steel(value: &SteelVal) -> SteelResult<i32> {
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

pub(super) fn finite_number(value: SteelVal, context: &str) -> SteelResult<f64> {
    let number = float_from_steel(&value, context)?;
    if !number.is_finite() {
        return Err(fail(
            ErrorKind::Generic,
            format!("{context}: value must be finite, got {number}"),
        ));
    }
    Ok(number)
}

pub(super) fn in_range(number: f64, min: f64, max: f64, context: &str) -> SteelResult<f64> {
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
pub(super) fn list_items(value: &SteelVal, context: &str) -> SteelResult<Vec<SteelVal>> {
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

pub(super) fn parse_beat_at_least_zero(value: &SteelVal, context: &str) -> SteelResult<Beat> {
    let beat = beat_from_steel(value, context)?;
    if beat < Beat::from_integer(0) {
        return Err(fail(
            ErrorKind::Generic,
            format!("{context}: value must not be negative, got {beat}"),
        ));
    }
    Ok(beat)
}

pub(super) fn parse_positive_beat(value: &SteelVal, context: &str) -> SteelResult<Beat> {
    let beat = beat_from_steel(value, context)?;
    if beat <= Beat::from_integer(0) {
        return Err(fail(
            ErrorKind::Generic,
            format!("{context}: value must be positive, got {beat}"),
        ));
    }
    Ok(beat)
}

/// Convert an exact beat into a Scheme number, preserving exact rationals when possible.
pub(super) fn beat_to_steel(beat: Beat) -> SteelVal {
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
