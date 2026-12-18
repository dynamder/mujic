use anyhow::Result;
use fundsp::prelude::*;

use super::{finish_unit, EffectContext, StereoBuffer};

pub(super) fn build(
    room_size: f64,
    decay: f64,
    damping: f64,
    mix: f64,
    sample_rate: u32,
) -> Result<Box<dyn AudioUnit>> {
    let wet = mix as f32;
    let dry = 1.0_f32 - wet;
    let reverb = reverb_stereo(room_size, decay, damping);
    let unit = (multipass::<U2>() * dry) & (reverb * wet);
    finish_unit(Box::new(unit), sample_rate)
}

const REVERB_BASE_DELAYS: [f64; 8] = [
    0.0297, 0.0371, 0.0411, 0.0437, 0.0531, 0.0593, 0.0617, 0.0671,
];
const REVERB_INPUT_L: [f32; 8] = [1.0, 1.0, -1.0, -1.0, 1.0, -1.0, 1.0, -1.0];
const REVERB_INPUT_R: [f32; 8] = [1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0];
const REVERB_OUT_L: [f32; 8] = [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0];
const REVERB_OUT_R: [f32; 8] = [1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0];

fn hadamard8(mut values: [f32; 8]) -> [f32; 8] {
    for stride in [1usize, 2, 4] {
        let step = stride * 2;
        let mut base = 0usize;
        while base < 8 {
            for offset in 0..stride {
                let a = values[base + offset];
                let b = values[base + offset + stride];
                values[base + offset] = a + b;
                values[base + offset + stride] = a - b;
            }
            base += step;
        }
    }
    values
}

/// Dynamic 8-line feedback delay network used when reverb parameters are automated.
/// The static path keeps fundsp's 32-channel FDN; this variant makes room size, decay,
/// damping and wet mix controllable per sample while preserving a smooth tail.
pub(super) fn process(
    base_room: f64,
    base_decay: f64,
    base_damping: f64,
    base_mix: f64,
    context: &EffectContext<'_>,
    output: &mut StereoBuffer<'_>,
) {
    if output.len() == 0 {
        return;
    }
    let sample_rate = context.sample_rate;
    let sample_rate_f = sample_rate as f64;
    let mut lines: Vec<Vec<f32>> = REVERB_BASE_DELAYS
        .iter()
        .map(|seconds| vec![0.0_f32; (seconds * 5.0 * sample_rate_f).ceil() as usize + 4])
        .collect();
    let mut write_positions = [0usize; 8];
    let mut filter_state = [0.0_f32; 8];
    let matrix_norm = 1.0 / 8.0_f32.sqrt();

    for index in 0..output.len() {
        let room = context
            .value("room-size", index, base_room)
            .clamp(5.0, 50.0);
        let decay = context.value("decay", index, base_decay).clamp(0.05, 15.0);
        let damping = context
            .value("damping", index, base_damping)
            .clamp(0.0, 1.0) as f32;
        let mix = context.value("mix", index, base_mix).clamp(0.0, 1.0) as f32;
        let dry = 1.0_f32 - mix;
        let room_scale = room / 10.0;

        let mut filtered = [0.0_f32; 8];
        let mut decayed = [0.0_f32; 8];
        for (line, line_buffer) in lines.iter().enumerate() {
            let buffer_len = line_buffer.len() as f64;
            let delay_samples = (REVERB_BASE_DELAYS[line] * room_scale * sample_rate_f)
                .clamp(1.0, buffer_len - 2.0);
            let read_position =
                (write_positions[line] as f64 - delay_samples).rem_euclid(buffer_len);
            let first = read_position.floor() as usize;
            let second = (first + 1) % line_buffer.len();
            let fraction = (read_position - read_position.floor()) as f32;
            let raw = line_buffer[first] * (1.0 - fraction) + line_buffer[second] * fraction;
            let smoothing = 1.0 - 0.95 * damping;
            filter_state[line] += smoothing * (raw - filter_state[line]);
            let delay_seconds = delay_samples / sample_rate_f;
            let gain = 10.0_f64
                .powf(-3.0 * delay_seconds / decay)
                .clamp(0.0, 0.9999) as f32;
            filtered[line] = filter_state[line];
            decayed[line] = filter_state[line] * gain;
        }

        let mixed = hadamard8(decayed);
        let input_l = output.left[index];
        let input_r = output.right[index];
        for (line, line_buffer) in lines.iter_mut().enumerate() {
            let input = (input_l * REVERB_INPUT_L[line] + input_r * REVERB_INPUT_R[line]) * 0.30
                + mixed[line] * matrix_norm;
            let position = write_positions[line];
            line_buffer[position] = input;
            write_positions[line] = (position + 1) % line_buffer.len();
        }

        let mut wet_l = 0.0_f32;
        let mut wet_r = 0.0_f32;
        for line in 0..8 {
            wet_l += filtered[line] * REVERB_OUT_L[line];
            wet_r += filtered[line] * REVERB_OUT_R[line];
        }
        wet_l *= 0.18;
        wet_r *= 0.18;
        output.left[index] = input_l * dry + wet_l * mix;
        output.right[index] = input_r * dry + wet_r * mix;
    }
}
