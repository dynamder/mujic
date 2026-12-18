use anyhow::Result;
use fundsp::prelude::*;

use super::filter::{make_svf, process_dynamic_filter, FixedSvfParams};
use super::{db_to_linear, finish_unit, EffectContext, StereoBuffer};

pub(super) fn build_bell(
    frequency: f64,
    q: f64,
    gain_db: f64,
    sample_rate: u32,
) -> Result<Box<dyn AudioUnit>> {
    let frequency = frequency as f32;
    let q = q as f32;
    let gain = db_to_linear(gain_db);
    let unit = multipass::<U2>()
        >> (bell_hz::<f32>(frequency, q, gain) | bell_hz::<f32>(frequency, q, gain));
    finish_unit(Box::new(unit), sample_rate)
}

pub(super) fn build_low_shelf(
    frequency: f64,
    q: f64,
    gain_db: f64,
    sample_rate: u32,
) -> Result<Box<dyn AudioUnit>> {
    let frequency = frequency as f32;
    let q = q as f32;
    let gain = db_to_linear(gain_db);
    let unit = multipass::<U2>()
        >> (lowshelf_hz::<f32>(frequency, q, gain) | lowshelf_hz::<f32>(frequency, q, gain));
    finish_unit(Box::new(unit), sample_rate)
}

pub(super) fn build_high_shelf(
    frequency: f64,
    q: f64,
    gain_db: f64,
    sample_rate: u32,
) -> Result<Box<dyn AudioUnit>> {
    let frequency = frequency as f32;
    let q = q as f32;
    let gain = db_to_linear(gain_db);
    let unit = multipass::<U2>()
        >> (highshelf_hz::<f32>(frequency, q, gain) | highshelf_hz::<f32>(frequency, q, gain));
    finish_unit(Box::new(unit), sample_rate)
}

pub(super) fn process_bell(
    frequency: f64,
    q: f64,
    gain_db: f64,
    context: &EffectContext<'_>,
    buffer: &mut StereoBuffer<'_>,
) {
    let sample_rate = context.sample_rate;
    process_dynamic_filter(
        FixedSvfParams {
            cutoff: frequency as f32,
            q: q as f32,
            gain: db_to_linear(gain_db),
        },
        "frequency",
        true,
        context,
        buffer,
        |params| {
            let mode = BellMode::<f32>::default();
            make_svf(mode, params, sample_rate)
        },
    );
}

pub(super) fn process_low_shelf(
    frequency: f64,
    q: f64,
    gain_db: f64,
    context: &EffectContext<'_>,
    buffer: &mut StereoBuffer<'_>,
) {
    let sample_rate = context.sample_rate;
    process_dynamic_filter(
        FixedSvfParams {
            cutoff: frequency as f32,
            q: q as f32,
            gain: db_to_linear(gain_db),
        },
        "frequency",
        true,
        context,
        buffer,
        |params| {
            let mode = LowshelfMode::<f32>::default();
            make_svf(mode, params, sample_rate)
        },
    );
}

pub(super) fn process_high_shelf(
    frequency: f64,
    q: f64,
    gain_db: f64,
    context: &EffectContext<'_>,
    buffer: &mut StereoBuffer<'_>,
) {
    let sample_rate = context.sample_rate;
    process_dynamic_filter(
        FixedSvfParams {
            cutoff: frequency as f32,
            q: q as f32,
            gain: db_to_linear(gain_db),
        },
        "frequency",
        true,
        context,
        buffer,
        |params| {
            let mode = HighshelfMode::<f32>::default();
            make_svf(mode, params, sample_rate)
        },
    );
}
