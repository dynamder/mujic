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
    MidiClip, Pattern, Session, SoundFontSource, SoundSource, Track, TrackKind,
};

type SteelResult<T> = Result<T, SteelErr>;

const MAX_REPEAT: i64 = 512;
const MAX_ECHO_TIMES: i64 = 32;

fn fail(kind: ErrorKind, message: impl Into<String>) -> SteelErr {
    SteelErr::new(kind, message.into())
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

fn prim_empty() -> Pattern {
    Pattern::empty()
}

fn prim_note(pitch: SteelVal, duration: SteelVal, velocity: SteelVal) -> SteelResult<Pattern> {
    let pitch = pitch_from_steel(&pitch)?;
    let duration = parse_positive_beat(&duration, "note duration")?;
    let velocity = int_from_steel(&velocity, "note velocity")?;
    if !(1..=127).contains(&velocity) {
        return Err(fail(
            ErrorKind::Generic,
            format!("note: velocity must be an integer in 1..=127, got {velocity}"),
        ));
    }
    Ok(Pattern::note(pitch, duration, velocity as i32))
}

fn prim_rest(duration: SteelVal) -> SteelResult<Pattern> {
    Ok(Pattern::rest(parse_positive_beat(
        &duration,
        "rest duration",
    )?))
}

fn prim_seq2(first: Pattern, second: Pattern) -> Pattern {
    first.seq(&second)
}

fn prim_par2(first: Pattern, second: Pattern) -> Pattern {
    first.parallel(&second)
}

fn prim_repeat(times: SteelVal, pattern: Pattern) -> SteelResult<Pattern> {
    let times = int_from_steel(&times, "repeat count")?;
    if !(0..=MAX_REPEAT).contains(&times) {
        return Err(fail(
            ErrorKind::Generic,
            format!("repeat: count must be in 0..={MAX_REPEAT}, got {times}"),
        ));
    }
    Ok(pattern.repeat(times as u32))
}

fn prim_transpose(semitones: SteelVal, pattern: Pattern) -> SteelResult<Pattern> {
    let semitones = int_from_steel(&semitones, "transpose semitones")?;
    if !(-127..=127).contains(&semitones) {
        return Err(fail(
            ErrorKind::Generic,
            format!("transpose: semitones must be in -127..=127, got {semitones}"),
        ));
    }
    Ok(pattern.transpose(semitones as i32))
}

fn prim_stretch(factor: SteelVal, pattern: Pattern) -> SteelResult<Pattern> {
    let factor = parse_positive_beat(&factor, "stretch factor")?;
    Ok(pattern.stretch(factor))
}

fn prim_velocity_ramp(from: SteelVal, to: SteelVal, pattern: Pattern) -> SteelResult<Pattern> {
    let from = int_from_steel(&from, "velocity-ramp start velocity")?;
    let to = int_from_steel(&to, "velocity-ramp end velocity")?;
    for (label, value) in [("start", from), ("end", to)] {
        if !(1..=127).contains(&value) {
            return Err(fail(
                ErrorKind::Generic,
                format!("velocity-ramp: {label} velocity must be in 1..=127, got {value}"),
            ));
        }
    }
    Ok(pattern.velocity_ramp(from as i32, to as i32))
}

/// Recognise the list produced by the Scheme `bar` helper: `(bar pattern ...)`.
fn bar_items(value: &SteelVal) -> SteelResult<Option<Vec<SteelVal>>> {
    let is_list = matches!(
        value,
        SteelVal::ListV(_) | SteelVal::Pair(_) | SteelVal::VectorV(_)
    );
    if !is_list {
        return Ok(None);
    }
    let items = list_items(value, "bar")?;
    match items.first() {
        Some(SteelVal::SymbolV(symbol)) if symbol.as_str() == "bar" => {
            Ok(Some(items[1..].to_vec()))
        }
        _ => Ok(None),
    }
}

/// `%phrase beats-per-bar body`: concatenate patterns; every `(bar ...)` group is
/// validated to last exactly `beats-per-bar` beats.
fn prim_phrase(beats_per_bar: SteelVal, body: SteelVal) -> SteelResult<Pattern> {
    let beats_per_bar = beat_from_steel(&beats_per_bar, "phrase beats-per-bar")?;
    if beats_per_bar <= Beat::from_integer(0) {
        return Err(fail(
            ErrorKind::Generic,
            format!(
                "phrase: beats-per-bar must be positive, got {}",
                format_beat(beats_per_bar)
            ),
        ));
    }

    let mut pattern = Pattern::empty();
    let mut bar_number = 0usize;
    for item in list_items(&body, "phrase body")? {
        if let Some(events) = bar_items(&item)? {
            bar_number += 1;
            let context = format!("phrase: bar {bar_number}");
            let mut bar = Pattern::empty();
            for event in events {
                let piece = Pattern::from_steelval(&event)
                    .map_err(|error| with_context(error, &context))?;
                bar = bar.seq(&piece);
            }
            if bar.span == Beat::from_integer(0) {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "phrase: bar {bar_number} is empty; expected {} beats",
                        format_beat(beats_per_bar)
                    ),
                ));
            }
            if bar.span != beats_per_bar {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "phrase: bar {bar_number} has {} beats, expected {}",
                        format_beat(bar.span),
                        format_beat(beats_per_bar)
                    ),
                ));
            }
            pattern = pattern.seq(&bar);
        } else {
            let piece =
                Pattern::from_steelval(&item).map_err(|error| with_context(error, "phrase"))?;
            pattern = pattern.seq(&piece);
        }
    }
    Ok(pattern)
}

fn prim_echo(
    pattern: Pattern,
    delay: SteelVal,
    decay: SteelVal,
    times: SteelVal,
) -> SteelResult<Pattern> {
    let delay = parse_positive_beat(&delay, "echo delay (in beats)")?;
    let decay = in_range(
        finite_number(decay, "echo decay")?,
        0.0,
        1.0,
        "echo decay (velocity multiplier per repeat)",
    )?;
    let times = int_from_steel(&times, "echo times")?;
    if !(0..=MAX_ECHO_TIMES).contains(&times) {
        return Err(fail(
            ErrorKind::Generic,
            format!("echo: times must be in 0..={MAX_ECHO_TIMES}, got {times}"),
        ));
    }
    Ok(pattern.echo(delay, decay, times as u32))
}

// ---------------------------------------------------------------------------
// Clips
// ---------------------------------------------------------------------------

fn prim_midi_clip(at: SteelVal, length: SteelVal, pattern: Pattern) -> SteelResult<MidiClip> {
    let at = parse_beat_at_least_zero(&at, "midi-clip start beat")?;
    let length = parse_positive_beat(&length, "midi-clip length (beats)")?;
    Ok(MidiClip {
        at,
        length,
        pattern,
    })
}

/// `%audio-clip at-seconds length-seconds path offset-seconds gain`.
/// Audio clips are placed on a real-time axis, independent of session tempo.
fn prim_audio_clip(
    at_seconds: SteelVal,
    length_seconds: SteelVal,
    source: SteelVal,
    offset_seconds: SteelVal,
    gain: SteelVal,
) -> SteelResult<AudioClip> {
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
    let source = string_from_steel(&source, "audio-clip source path")?;
    if source.trim().is_empty() {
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
        source,
        offset_seconds,
        gain,
    })
}

// ---------------------------------------------------------------------------
// Sound sources and audio effects
// ---------------------------------------------------------------------------

fn prim_soundfont(
    path: SteelVal,
    bank: SteelVal,
    program: SteelVal,
    gain: SteelVal,
) -> SteelResult<SoundSource> {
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
    }))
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

fn prim_midi_track(
    name: SteelVal,
    source: SoundSource,
    clips: SteelVal,
    bus: SteelVal,
    fx: SteelVal,
    gain: SteelVal,
    pan: SteelVal,
) -> SteelResult<Track> {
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
            source,
            clips: parsed_clips,
        },
        bus,
        fx,
        gain,
        pan,
    })
}

fn prim_audio_track(
    name: SteelVal,
    clips: SteelVal,
    bus: SteelVal,
    fx: SteelVal,
    gain: SteelVal,
    pan: SteelVal,
) -> SteelResult<Track> {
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
    })
}

fn prim_bus(
    name: SteelVal,
    parent: SteelVal,
    fx: SteelVal,
    gain: SteelVal,
    pan: SteelVal,
) -> SteelResult<Bus> {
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
    })
}

fn prim_session(
    tempo: SteelVal,
    master_fx: SteelVal,
    buses: SteelVal,
    tracks: SteelVal,
) -> SteelResult<Session> {
    let tempo = in_range(
        finite_number(tempo, "session tempo")?,
        20.0,
        400.0,
        "session tempo (BPM)",
    )?;
    let master_fx = parse_effects(&master_fx, "session master fx")?;
    let mut parsed_buses = Vec::new();
    for item in list_items(&buses, "session buses")? {
        parsed_buses
            .push(Bus::from_steelval(&item).map_err(|error| with_context(error, "session buses"))?);
    }
    let mut parsed_tracks = Vec::new();
    for item in list_items(&tracks, "session tracks")? {
        parsed_tracks.push(
            Track::from_steelval(&item).map_err(|error| with_context(error, "session tracks"))?,
        );
    }
    Ok(Session {
        tempo,
        master_fx,
        buses: parsed_buses,
        tracks: parsed_tracks,
    })
}

/// Register every Rust primitive into a fresh Steel engine.
pub fn register(engine: &mut Engine) {
    engine.register_fn("%empty", prim_empty);
    engine.register_fn("%note", prim_note);
    engine.register_fn("%rest", prim_rest);
    engine.register_fn("%seq2", prim_seq2);
    engine.register_fn("%par2", prim_par2);
    engine.register_fn("%phrase", prim_phrase);
    engine.register_fn("%repeat", prim_repeat);
    engine.register_fn("%transpose", prim_transpose);
    engine.register_fn("%stretch", prim_stretch);
    engine.register_fn("%velocity-ramp", prim_velocity_ramp);
    engine.register_fn("%echo", prim_echo);

    engine.register_fn("%midi-clip", prim_midi_clip);
    engine.register_fn("%audio-clip", prim_audio_clip);
    engine.register_fn("%soundfont", prim_soundfont);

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
    engine.register_fn("%session", prim_session);
}
