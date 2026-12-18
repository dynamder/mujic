//! Audio effects built on `fundsp` audio units and sample-accurate automated DSP.
//!
//! Every effect is a stereo (2-in, 2-out) unit. Each effect module owns both its static
//! `fundsp` construction and its automated processing implementation; tracks, buses and the
//! master chain all run through [`process_chain_automated`].

use std::collections::HashMap;
use std::f64::consts::FRAC_PI_4;

use anyhow::{anyhow, Result};
use fundsp::prelude::*;

use crate::automation::ParamLane;
use crate::music::AudioEffect;

mod chorus;
mod delay;
mod eq;
mod filter;
mod gain;
mod limiter;
mod reverb;
mod saturate;

pub(super) struct EffectContext<'a> {
    lanes: &'a HashMap<String, ParamLane>,
    tempo: f64,
    sample_rate: u32,
}

impl EffectContext<'_> {
    pub(super) fn value(&self, name: &str, frame: usize, base: f64) -> f64 {
        self.lanes.get(name).map_or(base, |lane| {
            lane.value_at_frame(frame, self.tempo, self.sample_rate, base)
        })
    }
}

pub(super) struct StereoBuffer<'a> {
    pub(super) left: &'a mut [f32],
    pub(super) right: &'a mut [f32],
}

impl StereoBuffer<'_> {
    pub(super) fn len(&self) -> usize {
        self.left.len()
    }
}

pub(super) fn db_to_linear(db: f64) -> f32 {
    10.0_f32.powf(db as f32 / 20.0)
}

pub(super) fn finish_unit(
    mut unit: Box<dyn AudioUnit>,
    sample_rate: u32,
) -> Result<Box<dyn AudioUnit>> {
    unit.set_sample_rate(sample_rate as f64);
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

fn build_unit(effect: &AudioEffect, sample_rate: u32) -> Result<Box<dyn AudioUnit>> {
    match effect {
        AudioEffect::Delay {
            time,
            feedback,
            mix,
        } => delay::build(*time, *feedback, *mix, sample_rate),
        AudioEffect::Reverb {
            room_size,
            decay,
            damping,
            mix,
        } => reverb::build(*room_size, *decay, *damping, *mix, sample_rate),
        AudioEffect::Lowpass { cutoff, q } => filter::build_lowpass(*cutoff, *q, sample_rate),
        AudioEffect::Highpass { cutoff, q } => filter::build_highpass(*cutoff, *q, sample_rate),
        AudioEffect::Bell {
            frequency,
            q,
            gain_db,
        } => eq::build_bell(*frequency, *q, *gain_db, sample_rate),
        AudioEffect::LowShelf {
            frequency,
            q,
            gain_db,
        } => eq::build_low_shelf(*frequency, *q, *gain_db, sample_rate),
        AudioEffect::HighShelf {
            frequency,
            q,
            gain_db,
        } => eq::build_high_shelf(*frequency, *q, *gain_db, sample_rate),
        AudioEffect::Saturate { drive, mix } => saturate::build(*drive, *mix, sample_rate),
        AudioEffect::Chorus { rate, depth, mix } => chorus::build(*rate, *depth, *mix, sample_rate),
        AudioEffect::Gain { gain_db } => gain::build(*gain_db, sample_rate),
        AudioEffect::Limiter { attack, release } => limiter::build(*attack, *release, sample_rate),
    }
}

fn process_static_effect(
    effect: &AudioEffect,
    sample_rate: u32,
    left: &mut [f32],
    right: &mut [f32],
) -> Result<()> {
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
    Ok(())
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
        process_static_effect(effect, sample_rate, left, right)?;
    }
    Ok(())
}

/// Apply a chain with optional parameter-event lanes per effect. Parameters without a lane
/// use the effect's declared value; unsupported parameters are rejected during validation.
pub fn process_chain_automated(
    effects: &[AudioEffect],
    automation: &[HashMap<String, ParamLane>],
    tempo: f64,
    sample_rate: u32,
    left: &mut [f32],
    right: &mut [f32],
) -> Result<()> {
    debug_assert_eq!(left.len(), right.len());
    for (index, effect) in effects.iter().enumerate() {
        let lanes = automation.get(index).filter(|lanes| !lanes.is_empty());
        match lanes {
            None => process_static_effect(effect, sample_rate, left, right)?,
            Some(lanes) => {
                let context = EffectContext {
                    lanes,
                    tempo,
                    sample_rate,
                };
                let mut buffer = StereoBuffer {
                    left: &mut *left,
                    right: &mut *right,
                };
                process_automated_effect(effect, &context, &mut buffer);
            }
        }
    }
    Ok(())
}

fn process_automated_effect(
    effect: &AudioEffect,
    context: &EffectContext<'_>,
    buffer: &mut StereoBuffer<'_>,
) {
    match effect {
        AudioEffect::Lowpass { cutoff, q } => filter::process_lowpass(*cutoff, *q, context, buffer),
        AudioEffect::Highpass { cutoff, q } => {
            filter::process_highpass(*cutoff, *q, context, buffer)
        }
        AudioEffect::Bell {
            frequency,
            q,
            gain_db,
        } => eq::process_bell(*frequency, *q, *gain_db, context, buffer),
        AudioEffect::LowShelf {
            frequency,
            q,
            gain_db,
        } => eq::process_low_shelf(*frequency, *q, *gain_db, context, buffer),
        AudioEffect::HighShelf {
            frequency,
            q,
            gain_db,
        } => eq::process_high_shelf(*frequency, *q, *gain_db, context, buffer),
        AudioEffect::Gain { gain_db } => gain::process(*gain_db, context, buffer),
        AudioEffect::Saturate { drive, mix } => saturate::process(*drive, *mix, context, buffer),
        AudioEffect::Delay {
            time,
            feedback,
            mix,
        } => delay::process(*time, *feedback, *mix, context, buffer),
        AudioEffect::Reverb {
            room_size,
            decay,
            damping,
            mix,
        } => reverb::process(*room_size, *decay, *damping, *mix, context, buffer),
        AudioEffect::Chorus { rate, depth, mix } => {
            chorus::process(*rate, *depth, *mix, context, buffer)
        }
        AudioEffect::Limiter { attack, release } => {
            limiter::process(*attack, *release, context, buffer)
        }
    }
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
    fn automated_delay_follows_parameter_lanes() {
        use crate::automation::ParamLane;
        use crate::music::{Beat, ParamEvent, ParamEventKind, ParamTarget};

        let lane = ParamLane::from_events(&[ParamEvent {
            target: ParamTarget::TrackGain("loop".to_string()),
            kind: ParamEventKind::Step {
                at: Beat::from_integer(0),
                value: 0.5,
            },
        }]);
        let mut lanes = HashMap::new();
        lanes.insert("mix".to_string(), lane);

        // 0.01 s at 8 kHz = 80 samples; impulse echoes decay by feedback 0.5.
        let mut left = vec![0.0_f32; 260];
        let mut right = vec![0.0_f32; 260];
        left[0] = 1.0;
        right[0] = 1.0;
        process_chain_automated(
            &[AudioEffect::Delay {
                time: 0.01,
                feedback: 0.5,
                mix: 1.0,
            }],
            &[lanes],
            60.0,
            8_000,
            &mut left,
            &mut right,
        )
        .unwrap();
        assert!((left[0] - 0.5).abs() < 1e-4, "dry half: {}", left[0]);
        assert!((left[80] - 0.5).abs() < 1e-4, "first echo: {}", left[80]);
        assert!(
            (left[160] - 0.25).abs() < 1e-4,
            "second echo: {}",
            left[160]
        );
        assert!(left
            .iter()
            .chain(right.iter())
            .all(|sample| sample.is_finite()));
    }

    fn step_lane(value: f64) -> ParamLane {
        use crate::music::{Beat, ParamEvent, ParamEventKind, ParamTarget};

        ParamLane::from_events(&[ParamEvent {
            target: ParamTarget::TrackGain("test".to_string()),
            kind: ParamEventKind::Step {
                at: Beat::from_integer(0),
                value,
            },
        }])
    }

    #[test]
    fn automated_reverb_chorus_and_limiter_follow_parameter_lanes() {
        // Reverb: increasing wet mix activates the tail from an impulse.
        let mut dry_left = vec![0.0_f32; 4_000];
        let mut dry_right = vec![0.0_f32; 4_000];
        dry_left[0] = 1.0;
        dry_right[0] = 1.0;
        let mut dry_lanes = HashMap::new();
        dry_lanes.insert("mix".to_string(), step_lane(0.0));
        process_chain_automated(
            &[AudioEffect::Reverb {
                room_size: 12.0,
                decay: 2.0,
                damping: 0.4,
                mix: 0.5,
            }],
            &[dry_lanes],
            60.0,
            16_000,
            &mut dry_left,
            &mut dry_right,
        )
        .unwrap();
        let mut wet_left = vec![0.0_f32; 4_000];
        let mut wet_right = vec![0.0_f32; 4_000];
        wet_left[0] = 1.0;
        wet_right[0] = 1.0;
        let mut wet_lanes = HashMap::new();
        wet_lanes.insert("mix".to_string(), step_lane(0.6));
        wet_lanes.insert("decay".to_string(), step_lane(2.0));
        wet_lanes.insert("room-size".to_string(), step_lane(12.0));
        wet_lanes.insert("damping".to_string(), step_lane(0.4));
        process_chain_automated(
            &[AudioEffect::Reverb {
                room_size: 12.0,
                decay: 2.0,
                damping: 0.4,
                mix: 0.0,
            }],
            &[wet_lanes],
            60.0,
            16_000,
            &mut wet_left,
            &mut wet_right,
        )
        .unwrap();
        let dry_tail: f32 = dry_left[100..].iter().map(|x| x * x).sum();
        let wet_tail: f32 = wet_left[100..]
            .iter()
            .chain(wet_right[100..].iter())
            .map(|x| x * x)
            .sum();
        assert!(wet_tail > 1e-4, "automated reverb had no tail: {wet_tail}");
        assert!(wet_tail > dry_tail * 100.0 + 1e-4);
        assert!(wet_left
            .iter()
            .chain(wet_right.iter())
            .all(|x| x.is_finite()));

        // Chorus: automated mix/depth/rate widens mono input and preserves stereo width.
        let mono: Vec<f32> = (0..3_000)
            .map(|index| ((index as f32) * 0.08).sin() * 0.3)
            .collect();
        let mut left = mono.clone();
        let mut right = mono;
        let mut lanes = HashMap::new();
        lanes.insert("rate".to_string(), step_lane(0.7));
        lanes.insert("depth".to_string(), step_lane(0.006));
        lanes.insert("mix".to_string(), step_lane(0.5));
        process_chain_automated(
            &[AudioEffect::Chorus {
                rate: 0.5,
                depth: 0.004,
                mix: 0.2,
            }],
            &[lanes],
            60.0,
            16_000,
            &mut left,
            &mut right,
        )
        .unwrap();
        assert!(left.iter().zip(&right).any(|(l, r)| (l - r).abs() > 1e-4));
        assert!(left
            .iter()
            .chain(right.iter())
            .all(|sample| sample.is_finite()));

        // Limiter: a hot signal is kept under the ceiling and release automation changes
        // how quickly the gain recovers after a burst.
        let make_signal = || {
            let mut left = vec![0.0_f32; 8_000];
            let mut right = vec![0.0_f32; 8_000];
            for index in 0..8_000 {
                let burst = if (300..700).contains(&index) {
                    2.0
                } else {
                    0.15
                };
                let sample = burst * ((index as f32) * 0.21).sin();
                left[index] = sample;
                right[index] = sample;
            }
            (left, right)
        };
        let run_limiter = |release: f64| {
            let (mut left, mut right) = make_signal();
            let mut lanes = HashMap::new();
            lanes.insert("attack".to_string(), step_lane(0.005));
            lanes.insert("release".to_string(), step_lane(release));
            process_chain_automated(
                &[AudioEffect::Limiter {
                    attack: 0.005,
                    release: 0.1,
                }],
                &[lanes],
                60.0,
                16_000,
                &mut left,
                &mut right,
            )
            .unwrap();
            assert!(left
                .iter()
                .chain(right.iter())
                .all(|sample| sample.is_finite() && sample.abs() <= 1.0001));
            (left, right)
        };
        let (fast_left, fast_right) = run_limiter(0.2);
        let (slow_left, slow_right) = run_limiter(5.0);
        let quiet = 2_000..6_000;
        let fast_energy: f32 = fast_left[quiet.clone()]
            .iter()
            .chain(fast_right[quiet.clone()].iter())
            .map(|x| x * x)
            .sum();
        let slow_energy: f32 = slow_left[quiet.clone()]
            .iter()
            .chain(slow_right[quiet].iter())
            .map(|x| x * x)
            .sum();
        assert!(
            fast_energy > slow_energy * 1.2,
            "long release should recover slower: fast {fast_energy}, slow {slow_energy}"
        );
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
