//! Audio effects built on `fundsp` audio units.
//!
//! Every effect is a stereo (2-in, 2-out) unit constructed from fundsp's functional DSP
//! combinators. Track inserts, bus inserts and the master chain all run through here.

use std::f64::consts::FRAC_PI_4;

use anyhow::{anyhow, Result};
use fundsp::prelude::*;

use crate::music::AudioEffect;

fn build_unit(effect: &AudioEffect, sample_rate: u32) -> Result<Box<dyn AudioUnit>> {
    let rate = sample_rate as f64;
    let mut unit: Box<dyn AudioUnit> = match effect {
        AudioEffect::Delay {
            time: delay_time,
            feedback: feedback_amount,
            mix: wet_mix,
        } => {
            let feedback_gain = *feedback_amount as f32;
            let wet = *wet_mix as f32;
            let dry = 1.0_f32 - wet;
            // pass() & feedback(delay(t) * g) is the fundsp idiom for a feedback delay.
            let echo = feedback::<U2, _>((delay(*delay_time) | delay(*delay_time)) * feedback_gain);
            let unit = (multipass::<U2>() * dry) & (echo * wet);
            Box::new(unit)
        }
        AudioEffect::Reverb {
            room_size,
            decay,
            damping,
            mix,
        } => {
            let wet = *mix as f32;
            let dry = 1.0_f32 - wet;
            let reverb = reverb_stereo(*room_size, *decay, *damping);
            let unit = (multipass::<U2>() * dry) & (reverb * wet);
            Box::new(unit)
        }
        AudioEffect::Lowpass { cutoff, q } => {
            let cutoff = *cutoff as f32;
            let q = *q as f32;
            let unit =
                multipass::<U2>() >> (lowpass_hz::<f32>(cutoff, q) | lowpass_hz::<f32>(cutoff, q));
            Box::new(unit)
        }
        AudioEffect::Highpass { cutoff, q } => {
            let cutoff = *cutoff as f32;
            let q = *q as f32;
            let unit = multipass::<U2>()
                >> (highpass_hz::<f32>(cutoff, q) | highpass_hz::<f32>(cutoff, q));
            Box::new(unit)
        }
        AudioEffect::Bell {
            frequency,
            q,
            gain_db,
        } => {
            let frequency = *frequency as f32;
            let q = *q as f32;
            let gain = 10.0_f32.powf(*gain_db as f32 / 20.0);
            let unit = multipass::<U2>()
                >> (bell_hz::<f32>(frequency, q, gain) | bell_hz::<f32>(frequency, q, gain));
            Box::new(unit)
        }
        AudioEffect::LowShelf {
            frequency,
            q,
            gain_db,
        } => {
            let frequency = *frequency as f32;
            let q = *q as f32;
            let gain = 10.0_f32.powf(*gain_db as f32 / 20.0);
            let unit = multipass::<U2>()
                >> (lowshelf_hz::<f32>(frequency, q, gain)
                    | lowshelf_hz::<f32>(frequency, q, gain));
            Box::new(unit)
        }
        AudioEffect::HighShelf {
            frequency,
            q,
            gain_db,
        } => {
            let frequency = *frequency as f32;
            let q = *q as f32;
            let gain = 10.0_f32.powf(*gain_db as f32 / 20.0);
            let unit = multipass::<U2>()
                >> (highshelf_hz::<f32>(frequency, q, gain)
                    | highshelf_hz::<f32>(frequency, q, gain));
            Box::new(unit)
        }
        AudioEffect::Saturate { drive, mix } => {
            let drive = *drive as f32;
            let wet = *mix as f32;
            let dry = 1.0_f32 - wet;
            let shaped = multipass::<U2>() >> (shape(Tanh(drive)) | shape(Tanh(drive)));
            let unit = (multipass::<U2>() * dry) & (shaped * wet);
            Box::new(unit)
        }
        AudioEffect::Chorus { rate, depth, mix } => {
            let rate = *rate as f32;
            let depth = *depth as f32;
            let wet = *mix as f32;
            let dry = 1.0_f32 - wet;
            // fundsp's chorus is mono; pair two instances with different LFO seeds to
            // decorrelate left/right and give a mono source stereo width.
            let sep = 0.012_f32;
            let chorus =
                multipass::<U2>() >> (chorus(1, sep, depth, rate) | chorus(2, sep, depth, rate));
            let unit = (multipass::<U2>() * dry) & (chorus * wet);
            Box::new(unit)
        }
        AudioEffect::Gain { gain_db } => {
            let gain = db_amp(*gain_db as f32);
            let unit = multipass::<U2>() * gain;
            Box::new(unit)
        }
        AudioEffect::Limiter { attack, release } => {
            Box::new(limiter_stereo(*attack as f32, *release as f32))
        }
    };

    unit.set_sample_rate(rate);
    unit.allocate();
    if unit.inputs() != 2 || unit.outputs() != 2 {
        return Err(anyhow!(
            "internal error: effect unit has {} inputs and {} outputs, expected stereo",
            unit.inputs(),
            unit.outputs()
        ));
    }
    Ok(unit)
}

/// Apply a chain of stereo effects in place, in order.
pub fn process_chain(
    effects: &[AudioEffect],
    sample_rate: u32,
    left: &mut [f32],
    right: &mut [f32],
) -> Result<()> {
    debug_assert_eq!(left.len(), right.len());
    for effect in effects {
        let mut unit = build_unit(effect, sample_rate)?;
        let mut input = BufferArray::<U2>::new();
        let mut output = BufferArray::<U2>::new();
        let mut offset = 0usize;
        while offset < left.len() {
            let remaining = left.len() - offset;
            let block = if remaining < fundsp::MAX_BUFFER_SIZE {
                remaining
            } else {
                fundsp::MAX_BUFFER_SIZE
            };
            input.channel_f32_mut(0)[..block].copy_from_slice(&left[offset..offset + block]);
            input.channel_f32_mut(1)[..block].copy_from_slice(&right[offset..offset + block]);
            unit.process(block, &input.buffer_ref(), &mut output.buffer_mut());
            left[offset..offset + block].copy_from_slice(&output.channel_f32(0)[..block]);
            right[offset..offset + block].copy_from_slice(&output.channel_f32(1)[..block]);
            offset += block;
        }
    }
    Ok(())
}

/// Apply a mixer strip's fader and pan (constant-power panning).
pub fn apply_gain_pan(left: &mut [f32], right: &mut [f32], gain: f64, pan: f64) {
    let angle = (pan.clamp(-1.0, 1.0) + 1.0) * FRAC_PI_4;
    let gain_left = (angle.cos() * gain) as f32;
    let gain_right = (angle.sin() * gain) as f32;
    for sample in left.iter_mut() {
        *sample *= gain_left;
    }
    for sample in right.iter_mut() {
        *sample *= gain_right;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_creates_feedback_tail() {
        let effects = [AudioEffect::Delay {
            time: 0.002,
            feedback: 0.5,
            mix: 0.5,
        }];
        // At 8000 Hz a 2 ms delay is 16 samples, so use a buffer longer than one repeat.
        let mut left = vec![0.0_f32; 128];
        let mut right = vec![0.0_f32; 128];
        left[0] = 1.0;
        right[0] = 1.0;
        process_chain(&effects, 8_000, &mut left, &mut right).unwrap();
        assert!(left[0].abs() > 0.01);
        assert!(left[20..].iter().any(|sample| sample.abs() > 0.01));
        assert!(left.iter().all(|sample| sample.is_finite()));
    }

    #[test]
    fn eq_saturation_chorus_and_limiter_run_and_chorus_widens_mono() {
        let mono: Vec<f32> = (0..4_000)
            .map(|index| ((index as f32) * 0.05).sin() * 0.2)
            .collect();
        let mut left = mono.clone();
        let mut right = mono.clone();
        let effects = [
            AudioEffect::Bell {
                frequency: 900.0,
                q: 1.0,
                gain_db: 3.0,
            },
            AudioEffect::LowShelf {
                frequency: 150.0,
                q: 0.7,
                gain_db: 1.0,
            },
            AudioEffect::HighShelf {
                frequency: 5_000.0,
                q: 0.7,
                gain_db: -2.0,
            },
            AudioEffect::Saturate {
                drive: 1.5,
                mix: 0.3,
            },
            AudioEffect::Chorus {
                rate: 0.5,
                depth: 0.004,
                mix: 0.3,
            },
            AudioEffect::Limiter {
                attack: 0.005,
                release: 0.1,
            },
        ];
        process_chain(&effects, 16_000, &mut left, &mut right).unwrap();
        assert!(left
            .iter()
            .chain(right.iter())
            .all(|sample| sample.is_finite()));
        assert!(left.iter().any(|sample| sample.abs() > 0.01));

        // A chorus with different LFO seeds for L/R should decorrelate a mono input.
        let mut left = mono.clone();
        let mut right = mono;
        process_chain(
            &[AudioEffect::Chorus {
                rate: 0.5,
                depth: 0.004,
                mix: 0.5,
            }],
            16_000,
            &mut left,
            &mut right,
        )
        .unwrap();
        assert!(left.iter().zip(&right).any(|(l, r)| (l - r).abs() > 1e-4));
    }

    #[test]
    fn reverb_and_filters_produce_finite_audio() {
        let mut left = vec![0.0_f32; 2000];
        let mut right = vec![0.0_f32; 2000];
        for (index, sample) in left.iter_mut().enumerate() {
            *sample = ((index as f32) * 0.05).sin() * 0.2;
        }
        right.copy_from_slice(&left);
        let effects = [
            AudioEffect::Highpass {
                cutoff: 80.0,
                q: 0.7,
            },
            AudioEffect::Lowpass {
                cutoff: 4_000.0,
                q: 0.7,
            },
            AudioEffect::Reverb {
                room_size: 10.0,
                decay: 0.3,
                damping: 0.5,
                mix: 0.25,
            },
        ];
        process_chain(&effects, 16_000, &mut left, &mut right).unwrap();
        assert!(left.iter().all(|sample| sample.is_finite()));
        assert!(right.iter().all(|sample| sample.is_finite()));
        assert!(left.iter().any(|sample| sample.abs() > 0.01));
    }
}
