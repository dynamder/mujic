use std::collections::VecDeque;

use anyhow::Result;
use fundsp::prelude::*;

use super::{finish_unit, EffectContext, StereoBuffer};

pub(super) fn build(attack: f64, release: f64, sample_rate: u32) -> Result<Box<dyn AudioUnit>> {
    finish_unit(
        Box::new(limiter_stereo(attack as f32, release as f32)),
        sample_rate,
    )
}

/// Dynamic linked stereo look-ahead limiter used when attack or release is automated.
/// Its look-ahead length is the maximum attack time seen in the lane, so the follower has
/// enough warning to keep peaks under the ceiling; output is centered around unity gain.
pub(super) fn process(
    base_attack: f64,
    base_release: f64,
    context: &EffectContext<'_>,
    output: &mut StereoBuffer<'_>,
) {
    if output.len() == 0 {
        return;
    }
    let sample_rate = context.sample_rate;
    let sample_rate_f = sample_rate as f64;
    let mut max_attack = base_attack.clamp(0.001, 0.5);
    if context.lanes.contains_key("attack") {
        for index in 0..output.len() {
            let attack = context
                .value("attack", index, base_attack)
                .clamp(0.001, 0.5);
            max_attack = max_attack.max(attack);
        }
    }
    let lookahead = std::cmp::Ord::max((max_attack * sample_rate_f).ceil() as usize, 1);
    let mut delay_l = vec![0.0_f32; lookahead];
    let mut delay_r = vec![0.0_f32; lookahead];
    let mut peaks: VecDeque<(usize, f32)> = VecDeque::with_capacity(lookahead);
    let mut envelope = 1.0_f32;

    for index in 0..output.len() {
        let peak = output.left[index].abs().max(output.right[index].abs());
        while let Some(&(oldest, _)) = peaks.front() {
            if oldest + lookahead <= index {
                peaks.pop_front();
            } else {
                break;
            }
        }
        while let Some(&(_, back_peak)) = peaks.back() {
            if back_peak <= peak {
                peaks.pop_back();
            } else {
                break;
            }
        }
        peaks.push_back((index, peak));

        let write = index % lookahead;
        let delayed_l = delay_l[write];
        let delayed_r = delay_r[write];
        delay_l[write] = output.left[index];
        delay_r[write] = output.right[index];

        if index < lookahead {
            if index + 1 == lookahead {
                let window_peak = peaks.front().map_or(0.0, |&(_, value)| value);
                envelope = (window_peak * 1.10).max(1.0);
            }
            output.left[index] = 0.0;
            output.right[index] = 0.0;
            continue;
        }

        let window_peak = peaks.front().map_or(0.0, |&(_, value)| value);
        let target = (window_peak * 1.10).max(1.0);
        let attack = context
            .value("attack", index, base_attack)
            .clamp(0.001, 0.5);
        let release = context
            .value("release", index, base_release)
            .clamp(0.01, 5.0);
        let time_constant = if target > envelope {
            attack * 0.4
        } else {
            release * 0.4
        };
        let coefficient = 1.0 - (-1.0 / (time_constant * sample_rate_f)).exp() as f32;
        envelope += (target - envelope) * coefficient;
        let gain = 1.0 / envelope.max(1e-6);
        output.left[index] = (delayed_l * gain).clamp(-1.0, 1.0);
        output.right[index] = (delayed_r * gain).clamp(-1.0, 1.0);
    }
}
