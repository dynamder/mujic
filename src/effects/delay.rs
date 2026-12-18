use anyhow::Result;
use fundsp::prelude::*;

use super::{finish_unit, EffectContext, StereoBuffer};

pub(super) fn build(
    time: f64,
    feedback_amount: f64,
    mix: f64,
    sample_rate: u32,
) -> Result<Box<dyn AudioUnit>> {
    let feedback_gain = feedback_amount as f32;
    let wet = mix as f32;
    let dry = 1.0_f32 - wet;
    // pass() & feedback(delay(t) * g) is the fundsp idiom for a feedback delay.
    let echo = feedback::<U2, _>((delay(time) | delay(time)) * feedback_gain);
    let unit = (multipass::<U2>() * dry) & (echo * wet);
    finish_unit(Box::new(unit), sample_rate)
}

pub(super) fn process(
    base_time: f64,
    base_feedback: f64,
    base_mix: f64,
    context: &EffectContext<'_>,
    buffer: &mut StereoBuffer<'_>,
) {
    const MAX_DELAY_SECONDS: f64 = 5.0;
    let sample_rate = context.sample_rate;
    let max_samples = (MAX_DELAY_SECONDS * sample_rate as f64).ceil() as usize + 2;
    let mut left_buffer = vec![0.0_f32; max_samples];
    let mut right_buffer = vec![0.0_f32; max_samples];
    let mut write = 0usize;
    for index in 0..buffer.len() {
        let delay_time = context
            .value("time", index, base_time)
            .clamp(0.001, MAX_DELAY_SECONDS);
        let feedback = context
            .value("feedback", index, base_feedback)
            .clamp(0.0, 0.95) as f32;
        let wet = context.value("mix", index, base_mix).clamp(0.0, 1.0) as f32;
        let dry = 1.0 - wet;
        let delay_samples = delay_time * sample_rate as f64;
        let read_position = (write as f64 - delay_samples).rem_euclid(max_samples as f64);
        let first = read_position.floor() as usize;
        let second = (first + 1) % max_samples;
        let fraction = (read_position - read_position.floor()) as f32;
        let delayed_l = left_buffer[first] * (1.0 - fraction) + left_buffer[second] * fraction;
        let delayed_r = right_buffer[first] * (1.0 - fraction) + right_buffer[second] * fraction;
        let input_l = buffer.left[index];
        let input_r = buffer.right[index];
        left_buffer[write] = input_l + delayed_l * feedback;
        right_buffer[write] = input_r + delayed_r * feedback;
        buffer.left[index] = input_l * dry + delayed_l * wet;
        buffer.right[index] = input_r * dry + delayed_r * wet;
        write = (write + 1) % max_samples;
    }
}
