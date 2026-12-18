use anyhow::Result;
use fundsp::prelude::*;

use super::{finish_unit, EffectContext, StereoBuffer};

pub(super) fn build(
    rate: f64,
    depth: f64,
    mix: f64,
    sample_rate: u32,
) -> Result<Box<dyn AudioUnit>> {
    let rate = rate as f32;
    let depth = depth as f32;
    let wet = mix as f32;
    let dry = 1.0_f32 - wet;
    // fundsp's chorus is mono; pair two instances with different LFO seeds to
    // decorrelate left/right and give a mono source stereo width.
    let sep = 0.012_f32;
    let chorus = multipass::<U2>() >> (chorus(1, sep, depth, rate) | chorus(2, sep, depth, rate));
    let unit = (multipass::<U2>() * dry) & (chorus * wet);
    finish_unit(Box::new(unit), sample_rate)
}

/// Dynamic stereo chorus used when rate, depth or mix is automated. Four interpolated
/// delay taps per channel share LFO phases with different offsets so mono input widens.
pub(super) fn process(
    base_rate: f64,
    base_depth: f64,
    base_mix: f64,
    context: &EffectContext<'_>,
    output: &mut StereoBuffer<'_>,
) {
    if output.len() == 0 {
        return;
    }
    const MAX_DELAY_SECONDS: f64 = 0.15;
    let sample_rate = context.sample_rate;
    let sample_rate_f = sample_rate as f64;
    let buffer_len = (MAX_DELAY_SECONDS * sample_rate_f).ceil() as usize + 4;
    let mut buffer_l = vec![0.0_f32; buffer_len];
    let mut buffer_r = vec![0.0_f32; buffer_len];
    let mut write_position = 0usize;
    let mut phases = [[0.0_f64, 1.3, 2.7, 4.1], [2.1, 0.4, 5.0, 3.3]];
    let separation = 0.012_f64;
    let tau = std::f64::consts::TAU;

    for index in 0..output.len() {
        let rate = context.value("rate", index, base_rate).clamp(0.05, 5.0);
        let depth = context.value("depth", index, base_depth).clamp(0.001, 0.05);
        let mix = context.value("mix", index, base_mix).clamp(0.0, 1.0) as f32;
        let dry = 1.0_f32 - mix;
        let input_l = output.left[index];
        let input_r = output.right[index];
        buffer_l[write_position] = input_l;
        buffer_r[write_position] = input_r;

        let mut wet_l = 0.0_f32;
        let mut wet_r = 0.0_f32;
        for (channel, (delay_buffer, input, wet)) in [
            (&buffer_l, input_l, &mut wet_l),
            (&buffer_r, input_r, &mut wet_r),
        ]
        .into_iter()
        .enumerate()
        {
            let mut taps = 0.0_f32;
            for (voice, phase) in phases[channel].iter_mut().enumerate() {
                let current = *phase;
                let lfo = 0.5 + 0.5 * current.sin();
                let delay_seconds = separation * (voice + 1) as f64 + depth * lfo;
                let delay_samples =
                    (delay_seconds * sample_rate_f).clamp(0.0, (buffer_len - 2) as f64);
                let read_position =
                    (write_position as f64 - delay_samples).rem_euclid(buffer_len as f64);
                let first = read_position.floor() as usize;
                let second = (first + 1) % buffer_len;
                let fraction = (read_position - read_position.floor()) as f32;
                taps += delay_buffer[first] * (1.0 - fraction) + delay_buffer[second] * fraction;
                let delta = tau * (rate + voice as f64 * 0.02) / sample_rate_f;
                *phase = (current + delta).rem_euclid(tau);
            }
            // Mirrors fundsp's chorus: 20% direct + 20% of each of four taps.
            *wet = 0.2 * input + 0.2 * taps;
        }
        output.left[index] = input_l * dry + wet_l * mix;
        output.right[index] = input_r * dry + wet_r * mix;
        write_position = (write_position + 1) % buffer_len;
    }
}
