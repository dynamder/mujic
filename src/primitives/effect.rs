use steel::rerrs::ErrorKind;
use steel::rvals::{FromSteelVal, SteelVal};
use steel::steel_vm::engine::Engine;
use steel::steel_vm::register_fn::RegisterFn;

use crate::music::AudioEffect;

use super::convert::{fail, finite_number, list_items, with_context, SteelResult};

pub(super) fn parse_effects(value: &SteelVal, context: &str) -> SteelResult<Vec<AudioEffect>> {
    let mut effects = Vec::new();
    for item in list_items(value, context)? {
        effects
            .push(AudioEffect::from_steelval(&item).map_err(|error| with_context(error, context))?);
    }
    Ok(effects)
}

fn validated_effect(effect: AudioEffect, function: &str) -> SteelResult<AudioEffect> {
    effect
        .validate_parameters()
        .map_err(|error| fail(ErrorKind::Generic, format!("{function}: {error}")))?;
    Ok(effect)
}

fn prim_audio_delay(time: SteelVal, feedback: SteelVal, mix: SteelVal) -> SteelResult<AudioEffect> {
    let effect = AudioEffect::Delay {
        time: finite_number(time, "audio-delay time (seconds)")?,
        feedback: finite_number(feedback, "audio-delay feedback")?,
        mix: finite_number(mix, "audio-delay mix")?,
    };
    validated_effect(effect, "audio-delay")
}

fn prim_audio_reverb(
    room_size: SteelVal,
    decay: SteelVal,
    damping: SteelVal,
    mix: SteelVal,
) -> SteelResult<AudioEffect> {
    let effect = AudioEffect::Reverb {
        room_size: finite_number(room_size, "audio-reverb room size (meters)")?,
        decay: finite_number(decay, "audio-reverb decay (seconds)")?,
        damping: finite_number(damping, "audio-reverb damping")?,
        mix: finite_number(mix, "audio-reverb mix")?,
    };
    validated_effect(effect, "audio-reverb")
}

fn prim_audio_lowpass(cutoff: SteelVal, q: SteelVal) -> SteelResult<AudioEffect> {
    let effect = AudioEffect::Lowpass {
        cutoff: finite_number(cutoff, "audio-lowpass cutoff (Hz)")?,
        q: finite_number(q, "audio-lowpass q")?,
    };
    validated_effect(effect, "audio-lowpass")
}

fn prim_audio_highpass(cutoff: SteelVal, q: SteelVal) -> SteelResult<AudioEffect> {
    let effect = AudioEffect::Highpass {
        cutoff: finite_number(cutoff, "audio-highpass cutoff (Hz)")?,
        q: finite_number(q, "audio-highpass q")?,
    };
    validated_effect(effect, "audio-highpass")
}

fn parse_eq_params(
    frequency: SteelVal,
    q: SteelVal,
    gain_db: SteelVal,
    name: &str,
) -> SteelResult<(f64, f64, f64)> {
    Ok((
        finite_number(frequency, &format!("{name} frequency (Hz)"))?,
        finite_number(q, &format!("{name} q"))?,
        finite_number(gain_db, &format!("{name} gain (dB)"))?,
    ))
}

fn prim_audio_bell(
    frequency: SteelVal,
    q: SteelVal,
    gain_db: SteelVal,
) -> SteelResult<AudioEffect> {
    let (frequency, q, gain_db) = parse_eq_params(frequency, q, gain_db, "audio-bell")?;
    validated_effect(
        AudioEffect::Bell {
            frequency,
            q,
            gain_db,
        },
        "audio-bell",
    )
}

fn prim_audio_low_shelf(
    frequency: SteelVal,
    q: SteelVal,
    gain_db: SteelVal,
) -> SteelResult<AudioEffect> {
    let (frequency, q, gain_db) = parse_eq_params(frequency, q, gain_db, "audio-low-shelf")?;
    validated_effect(
        AudioEffect::LowShelf {
            frequency,
            q,
            gain_db,
        },
        "audio-low-shelf",
    )
}

fn prim_audio_high_shelf(
    frequency: SteelVal,
    q: SteelVal,
    gain_db: SteelVal,
) -> SteelResult<AudioEffect> {
    let (frequency, q, gain_db) = parse_eq_params(frequency, q, gain_db, "audio-high-shelf")?;
    validated_effect(
        AudioEffect::HighShelf {
            frequency,
            q,
            gain_db,
        },
        "audio-high-shelf",
    )
}

fn prim_audio_saturate(drive: SteelVal, mix: SteelVal) -> SteelResult<AudioEffect> {
    let effect = AudioEffect::Saturate {
        drive: finite_number(drive, "audio-saturate drive")?,
        mix: finite_number(mix, "audio-saturate mix")?,
    };
    validated_effect(effect, "audio-saturate")
}

fn prim_audio_chorus(rate: SteelVal, depth: SteelVal, mix: SteelVal) -> SteelResult<AudioEffect> {
    let effect = AudioEffect::Chorus {
        rate: finite_number(rate, "audio-chorus rate (Hz)")?,
        depth: finite_number(depth, "audio-chorus depth (seconds)")?,
        mix: finite_number(mix, "audio-chorus mix")?,
    };
    validated_effect(effect, "audio-chorus")
}

fn prim_audio_gain(gain_db: SteelVal) -> SteelResult<AudioEffect> {
    let effect = AudioEffect::Gain {
        gain_db: finite_number(gain_db, "audio-gain gain (dB)")?,
    };
    validated_effect(effect, "audio-gain")
}

fn prim_audio_limiter(attack: SteelVal, release: SteelVal) -> SteelResult<AudioEffect> {
    let effect = AudioEffect::Limiter {
        attack: finite_number(attack, "audio-limiter attack (seconds)")?,
        release: finite_number(release, "audio-limiter release (seconds)")?,
    };
    validated_effect(effect, "audio-limiter")
}

pub(super) fn register(engine: &mut Engine) {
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
}
