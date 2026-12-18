use anyhow::Result;
use fundsp::prelude::*;

use super::{db_to_linear, finish_unit, EffectContext, StereoBuffer};

pub(super) fn build(gain_db: f64, sample_rate: u32) -> Result<Box<dyn AudioUnit>> {
    let gain = db_amp(gain_db as f32);
    let unit = multipass::<U2>() * gain;
    finish_unit(Box::new(unit), sample_rate)
}

pub(super) fn process(
    base_gain_db: f64,
    context: &EffectContext<'_>,
    output: &mut StereoBuffer<'_>,
) {
    for index in 0..output.len() {
        let db = context.value("gain-db", index, base_gain_db);
        let gain = db_to_linear(db);
        output.left[index] *= gain;
        output.right[index] *= gain;
    }
}
