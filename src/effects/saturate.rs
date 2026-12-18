use anyhow::Result;
use fundsp::prelude::*;

use super::{finish_unit, EffectContext, StereoBuffer};

pub(super) fn build(drive: f64, mix: f64, sample_rate: u32) -> Result<Box<dyn AudioUnit>> {
    let drive = drive as f32;
    let wet = mix as f32;
    let dry = 1.0_f32 - wet;
    let shaped = multipass::<U2>() >> (shape(Tanh(drive)) | shape(Tanh(drive)));
    let unit = (multipass::<U2>() * dry) & (shaped * wet);
    finish_unit(Box::new(unit), sample_rate)
}

pub(super) fn process(
    base_drive: f64,
    base_mix: f64,
    context: &EffectContext<'_>,
    output: &mut StereoBuffer<'_>,
) {
    for index in 0..output.len() {
        let drive = context.value("drive", index, base_drive) as f32;
        let wet = context.value("mix", index, base_mix).clamp(0.0, 1.0) as f32;
        let dry = 1.0 - wet;
        let input_l = output.left[index];
        let input_r = output.right[index];
        output.left[index] = input_l * dry + (input_l * drive).tanh() * wet;
        output.right[index] = input_r * dry + (input_r * drive).tanh() * wet;
    }
}
