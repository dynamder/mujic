use steel::rerrs::ErrorKind;
use steel::rvals::SteelVal;
use steel::steel_vm::engine::Engine;
use steel::steel_vm::register_fn::RegisterFn;

use crate::music::{AudioClip, MidiClip, Pattern};

use super::convert::{
    fail, finite_number, in_range, located, parse_beat_at_least_zero, parse_positive_beat,
    string_from_steel, SteelResult,
};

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

pub(super) fn register(engine: &mut Engine) {
    engine.register_fn("%midi-clip", prim_midi_clip);
    engine.register_fn("%audio-clip", prim_audio_clip);
}
