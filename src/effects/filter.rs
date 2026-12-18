use anyhow::Result;
use fundsp::prelude::*;

use super::{finish_unit, EffectContext, StereoBuffer};

pub(super) struct FixedSvfParams {
    pub(super) cutoff: f32,
    pub(super) q: f32,
    pub(super) gain: f32,
}

pub(super) fn make_svf<M: SvfMode<f32>>(
    mode: M,
    params: &FixedSvfParams,
    sample_rate: u32,
) -> FixedSvf<f32, M> {
    let params = SvfParams {
        sample_rate: sample_rate as f32,
        cutoff: params.cutoff,
        q: params.q,
        gain: params.gain,
    };
    FixedSvf::new(mode, &params)
}

pub(super) fn build_lowpass(cutoff: f64, q: f64, sample_rate: u32) -> Result<Box<dyn AudioUnit>> {
    let cutoff = cutoff as f32;
    let q = q as f32;
    let unit = multipass::<U2>() >> (lowpass_hz::<f32>(cutoff, q) | lowpass_hz::<f32>(cutoff, q));
    finish_unit(Box::new(unit), sample_rate)
}

pub(super) fn build_highpass(cutoff: f64, q: f64, sample_rate: u32) -> Result<Box<dyn AudioUnit>> {
    let cutoff = cutoff as f32;
    let q = q as f32;
    let unit = multipass::<U2>() >> (highpass_hz::<f32>(cutoff, q) | highpass_hz::<f32>(cutoff, q));
    finish_unit(Box::new(unit), sample_rate)
}

pub(super) fn process_lowpass(
    cutoff: f64,
    q: f64,
    context: &EffectContext<'_>,
    buffer: &mut StereoBuffer<'_>,
) {
    let sample_rate = context.sample_rate;
    process_dynamic_filter(
        FixedSvfParams {
            cutoff: cutoff as f32,
            q: q as f32,
            gain: 1.0,
        },
        "cutoff",
        false,
        context,
        buffer,
        |params| {
            let mode = LowpassMode::<f32>::default();
            make_svf(mode, params, sample_rate)
        },
    );
}

pub(super) fn process_highpass(
    cutoff: f64,
    q: f64,
    context: &EffectContext<'_>,
    buffer: &mut StereoBuffer<'_>,
) {
    let sample_rate = context.sample_rate;
    process_dynamic_filter(
        FixedSvfParams {
            cutoff: cutoff as f32,
            q: q as f32,
            gain: 1.0,
        },
        "cutoff",
        false,
        context,
        buffer,
        |params| {
            let mode = HighpassMode::<f32>::default();
            make_svf(mode, params, sample_rate)
        },
    );
}

pub(super) fn process_dynamic_filter<M, F>(
    base: FixedSvfParams,
    cutoff_param: &str,
    has_gain: bool,
    context: &EffectContext<'_>,
    buffer: &mut StereoBuffer<'_>,
    make_filter: F,
) where
    M: SvfMode<f32>,
    F: Fn(&FixedSvfParams) -> FixedSvf<f32, M>,
{
    let mut left_filter = make_filter(&base);
    let mut right_filter = make_filter(&base);
    const BLOCK: usize = 32;
    let mut offset = 0usize;
    while offset < buffer.len() {
        let end = if offset + BLOCK < buffer.len() {
            offset + BLOCK
        } else {
            buffer.len()
        };
        let cutoff = context.value(cutoff_param, offset, base.cutoff as f64) as f32;
        let q = context.value("q", offset, base.q as f64) as f32;
        if has_gain {
            let gain_db = context.value(
                "gain-db",
                offset,
                (20.0 * (base.gain.max(1e-9)).log10()) as f64,
            );
            left_filter.set_cutoff_q_gain(cutoff, q, super::db_to_linear(gain_db));
            right_filter.set_cutoff_q_gain(cutoff, q, super::db_to_linear(gain_db));
        } else {
            left_filter.set_cutoff_q(cutoff, q);
            right_filter.set_cutoff_q(cutoff, q);
        }
        for index in offset..end {
            let input_l: Frame<f32, U1> = [buffer.left[index]].into();
            let output_l = left_filter.tick(&input_l);
            buffer.left[index] = output_l[0];
            let input_r: Frame<f32, U1> = [buffer.right[index]].into();
            let output_r = right_filter.tick(&input_r);
            buffer.right[index] = output_r[0];
        }
        offset = end;
    }
}
