//! Audio effects built on `fundsp` audio units.
//!
//! Every effect is a stereo (2-in, 2-out) unit constructed from fundsp's functional DSP
//! combinators. Track inserts, bus inserts and the master chain all run through here.

use std::collections::{HashMap, VecDeque};
use std::f64::consts::FRAC_PI_4;

use anyhow::{anyhow, Result};
use fundsp::prelude::*;

use crate::automation::ParamLane;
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
                process_automated_effect(effect, lanes, tempo, sample_rate, left, right)?
            }
        }
    }
    Ok(())
}

fn lane_value(
    lanes: &HashMap<String, ParamLane>,
    name: &str,
    frame: usize,
    tempo: f64,
    sample_rate: u32,
    base: f64,
) -> f64 {
    lanes.get(name).map_or(base, |lane| {
        lane.value_at_frame(frame, tempo, sample_rate, base)
    })
}

fn db_to_linear(db: f64) -> f32 {
    10.0_f32.powf(db as f32 / 20.0)
}

fn process_automated_effect(
    effect: &AudioEffect,
    lanes: &HashMap<String, ParamLane>,
    tempo: f64,
    sample_rate: u32,
    left: &mut [f32],
    right: &mut [f32],
) -> Result<()> {
    match effect {
        AudioEffect::Lowpass { cutoff, q } => process_dynamic_filter(
            FixedSvfParams {
                cutoff: *cutoff as f32,
                q: *q as f32,
                gain: 1.0,
            },
            "cutoff",
            false,
            lanes,
            tempo,
            sample_rate,
            left,
            right,
            |params| {
                let mode = LowpassMode::<f32>::default();
                make_svf(mode, params, sample_rate)
            },
        ),
        AudioEffect::Highpass { cutoff, q } => process_dynamic_filter(
            FixedSvfParams {
                cutoff: *cutoff as f32,
                q: *q as f32,
                gain: 1.0,
            },
            "cutoff",
            false,
            lanes,
            tempo,
            sample_rate,
            left,
            right,
            |params| {
                let mode = HighpassMode::<f32>::default();
                make_svf(mode, params, sample_rate)
            },
        ),
        AudioEffect::Bell {
            frequency,
            q,
            gain_db,
        } => process_dynamic_filter(
            FixedSvfParams {
                cutoff: *frequency as f32,
                q: *q as f32,
                gain: db_to_linear(*gain_db),
            },
            "frequency",
            true,
            lanes,
            tempo,
            sample_rate,
            left,
            right,
            |params| {
                let mode = BellMode::<f32>::default();
                make_svf(mode, params, sample_rate)
            },
        ),
        AudioEffect::LowShelf {
            frequency,
            q,
            gain_db,
        } => process_dynamic_filter(
            FixedSvfParams {
                cutoff: *frequency as f32,
                q: *q as f32,
                gain: db_to_linear(*gain_db),
            },
            "frequency",
            true,
            lanes,
            tempo,
            sample_rate,
            left,
            right,
            |params| {
                let mode = LowshelfMode::<f32>::default();
                make_svf(mode, params, sample_rate)
            },
        ),
        AudioEffect::HighShelf {
            frequency,
            q,
            gain_db,
        } => process_dynamic_filter(
            FixedSvfParams {
                cutoff: *frequency as f32,
                q: *q as f32,
                gain: db_to_linear(*gain_db),
            },
            "frequency",
            true,
            lanes,
            tempo,
            sample_rate,
            left,
            right,
            |params| {
                let mode = HighshelfMode::<f32>::default();
                make_svf(mode, params, sample_rate)
            },
        ),
        AudioEffect::Gain { gain_db } => {
            for index in 0..left.len() {
                let db = lane_value(lanes, "gain-db", index, tempo, sample_rate, *gain_db);
                let gain = db_to_linear(db);
                left[index] *= gain;
                right[index] *= gain;
            }
            Ok(())
        }
        AudioEffect::Saturate { drive, mix } => {
            for index in 0..left.len() {
                let drive = lane_value(lanes, "drive", index, tempo, sample_rate, *drive) as f32;
                let wet = lane_value(lanes, "mix", index, tempo, sample_rate, *mix).clamp(0.0, 1.0)
                    as f32;
                let dry = 1.0 - wet;
                let input_l = left[index];
                let input_r = right[index];
                left[index] = input_l * dry + (input_l * drive).tanh() * wet;
                right[index] = input_r * dry + (input_r * drive).tanh() * wet;
            }
            Ok(())
        }
        AudioEffect::Delay {
            time,
            feedback,
            mix,
        } => {
            process_dynamic_delay(
                *time,
                *feedback,
                *mix,
                lanes,
                tempo,
                sample_rate,
                left,
                right,
            );
            Ok(())
        }
        AudioEffect::Reverb {
            room_size,
            decay,
            damping,
            mix,
        } => {
            process_dynamic_reverb(
                *room_size,
                *decay,
                *damping,
                *mix,
                lanes,
                tempo,
                sample_rate,
                left,
                right,
            );
            Ok(())
        }
        AudioEffect::Chorus { rate, depth, mix } => {
            process_dynamic_chorus(*rate, *depth, *mix, lanes, tempo, sample_rate, left, right);
            Ok(())
        }
        AudioEffect::Limiter { attack, release } => {
            process_dynamic_limiter(*attack, *release, lanes, tempo, sample_rate, left, right);
            Ok(())
        }
    }
}

struct FixedSvfParams {
    cutoff: f32,
    q: f32,
    gain: f32,
}

fn make_svf<M: SvfMode<f32>>(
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

#[allow(clippy::too_many_arguments)]
fn process_dynamic_filter<M, F>(
    base: FixedSvfParams,
    cutoff_param: &str,
    has_gain: bool,
    lanes: &HashMap<String, ParamLane>,
    tempo: f64,
    sample_rate: u32,
    left: &mut [f32],
    right: &mut [f32],
    make_filter: F,
) -> Result<()>
where
    M: SvfMode<f32>,
    F: Fn(&FixedSvfParams) -> FixedSvf<f32, M>,
{
    let mut left_filter = make_filter(&base);
    let mut right_filter = make_filter(&base);
    const BLOCK: usize = 32;
    let mut offset = 0usize;
    while offset < left.len() {
        let end = if offset + BLOCK < left.len() {
            offset + BLOCK
        } else {
            left.len()
        };
        let cutoff = lane_value(
            lanes,
            cutoff_param,
            offset,
            tempo,
            sample_rate,
            base.cutoff as f64,
        ) as f32;
        let q = lane_value(lanes, "q", offset, tempo, sample_rate, base.q as f64) as f32;
        if has_gain {
            let gain_db = lane_value(
                lanes,
                "gain-db",
                offset,
                tempo,
                sample_rate,
                (20.0 * (base.gain.max(1e-9)).log10()) as f64,
            );
            left_filter.set_cutoff_q_gain(cutoff, q, db_to_linear(gain_db));
            right_filter.set_cutoff_q_gain(cutoff, q, db_to_linear(gain_db));
        } else {
            left_filter.set_cutoff_q(cutoff, q);
            right_filter.set_cutoff_q(cutoff, q);
        }
        for index in offset..end {
            let input_l: Frame<f32, U1> = [left[index]].into();
            let output_l = left_filter.tick(&input_l);
            left[index] = output_l[0];
            let input_r: Frame<f32, U1> = [right[index]].into();
            let output_r = right_filter.tick(&input_r);
            right[index] = output_r[0];
        }
        offset = end;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn process_dynamic_delay(
    base_time: f64,
    base_feedback: f64,
    base_mix: f64,
    lanes: &HashMap<String, ParamLane>,
    tempo: f64,
    sample_rate: u32,
    left: &mut [f32],
    right: &mut [f32],
) {
    const MAX_DELAY_SECONDS: f64 = 5.0;
    let max_samples = (MAX_DELAY_SECONDS * sample_rate as f64).ceil() as usize + 2;
    let mut left_buffer = vec![0.0_f32; max_samples];
    let mut right_buffer = vec![0.0_f32; max_samples];
    let mut write = 0usize;
    for index in 0..left.len() {
        let delay_time = lane_value(lanes, "time", index, tempo, sample_rate, base_time)
            .clamp(0.001, MAX_DELAY_SECONDS);
        let feedback = lane_value(lanes, "feedback", index, tempo, sample_rate, base_feedback)
            .clamp(0.0, 0.95) as f32;
        let wet =
            lane_value(lanes, "mix", index, tempo, sample_rate, base_mix).clamp(0.0, 1.0) as f32;
        let dry = 1.0 - wet;
        let delay_samples = delay_time * sample_rate as f64;
        let read_position = (write as f64 - delay_samples).rem_euclid(max_samples as f64);
        let first = read_position.floor() as usize;
        let second = (first + 1) % max_samples;
        let fraction = (read_position - read_position.floor()) as f32;
        let delayed_l = left_buffer[first] * (1.0 - fraction) + left_buffer[second] * fraction;
        let delayed_r = right_buffer[first] * (1.0 - fraction) + right_buffer[second] * fraction;
        let input_l = left[index];
        let input_r = right[index];
        left_buffer[write] = input_l + delayed_l * feedback;
        right_buffer[write] = input_r + delayed_r * feedback;
        left[index] = input_l * dry + delayed_l * wet;
        right[index] = input_r * dry + delayed_r * wet;
        write = (write + 1) % max_samples;
    }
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
#[allow(clippy::too_many_arguments)]
fn process_dynamic_reverb(
    base_room: f64,
    base_decay: f64,
    base_damping: f64,
    base_mix: f64,
    lanes: &HashMap<String, ParamLane>,
    tempo: f64,
    sample_rate: u32,
    left: &mut [f32],
    right: &mut [f32],
) {
    if left.is_empty() {
        return;
    }
    let sample_rate_f = sample_rate as f64;
    let mut buffers: Vec<Vec<f32>> = REVERB_BASE_DELAYS
        .iter()
        .map(|seconds| vec![0.0_f32; (seconds * 5.0 * sample_rate_f).ceil() as usize + 4])
        .collect();
    let mut write_positions = [0usize; 8];
    let mut filter_state = [0.0_f32; 8];
    let matrix_norm = 1.0 / 8.0_f32.sqrt();

    for index in 0..left.len() {
        let room =
            lane_value(lanes, "room-size", index, tempo, sample_rate, base_room).clamp(5.0, 50.0);
        let decay =
            lane_value(lanes, "decay", index, tempo, sample_rate, base_decay).clamp(0.05, 15.0);
        let damping = lane_value(lanes, "damping", index, tempo, sample_rate, base_damping)
            .clamp(0.0, 1.0) as f32;
        let mix =
            lane_value(lanes, "mix", index, tempo, sample_rate, base_mix).clamp(0.0, 1.0) as f32;
        let dry = 1.0_f32 - mix;
        let room_scale = room / 10.0;

        let mut filtered = [0.0_f32; 8];
        let mut decayed = [0.0_f32; 8];
        for (line, buffer) in buffers.iter().enumerate() {
            let buffer_len = buffer.len() as f64;
            let delay_samples = (REVERB_BASE_DELAYS[line] * room_scale * sample_rate_f)
                .clamp(1.0, buffer_len - 2.0);
            let read_position =
                (write_positions[line] as f64 - delay_samples).rem_euclid(buffer_len);
            let first = read_position.floor() as usize;
            let second = (first + 1) % buffer.len();
            let fraction = (read_position - read_position.floor()) as f32;
            let raw = buffer[first] * (1.0 - fraction) + buffer[second] * fraction;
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
        let input_l = left[index];
        let input_r = right[index];
        for (line, buffer) in buffers.iter_mut().enumerate() {
            let input = (input_l * REVERB_INPUT_L[line] + input_r * REVERB_INPUT_R[line]) * 0.30
                + mixed[line] * matrix_norm;
            let position = write_positions[line];
            buffer[position] = input;
            write_positions[line] = (position + 1) % buffer.len();
        }

        let mut wet_l = 0.0_f32;
        let mut wet_r = 0.0_f32;
        for line in 0..8 {
            wet_l += filtered[line] * REVERB_OUT_L[line];
            wet_r += filtered[line] * REVERB_OUT_R[line];
        }
        wet_l *= 0.18;
        wet_r *= 0.18;
        left[index] = input_l * dry + wet_l * mix;
        right[index] = input_r * dry + wet_r * mix;
    }
}

/// Dynamic stereo chorus used when rate, depth or mix is automated. Four interpolated
/// delay taps per channel share LFO phases with different offsets so mono input widens.
#[allow(clippy::too_many_arguments)]
fn process_dynamic_chorus(
    base_rate: f64,
    base_depth: f64,
    base_mix: f64,
    lanes: &HashMap<String, ParamLane>,
    tempo: f64,
    sample_rate: u32,
    left: &mut [f32],
    right: &mut [f32],
) {
    if left.is_empty() {
        return;
    }
    const MAX_DELAY_SECONDS: f64 = 0.15;
    let sample_rate_f = sample_rate as f64;
    let buffer_len = (MAX_DELAY_SECONDS * sample_rate_f).ceil() as usize + 4;
    let mut buffer_l = vec![0.0_f32; buffer_len];
    let mut buffer_r = vec![0.0_f32; buffer_len];
    let mut write_position = 0usize;
    let mut phases = [[0.0_f64, 1.3, 2.7, 4.1], [2.1, 0.4, 5.0, 3.3]];
    let separation = 0.012_f64;
    let tau = std::f64::consts::TAU;

    for index in 0..left.len() {
        let rate = lane_value(lanes, "rate", index, tempo, sample_rate, base_rate).clamp(0.05, 5.0);
        let depth =
            lane_value(lanes, "depth", index, tempo, sample_rate, base_depth).clamp(0.001, 0.05);
        let mix =
            lane_value(lanes, "mix", index, tempo, sample_rate, base_mix).clamp(0.0, 1.0) as f32;
        let dry = 1.0_f32 - mix;
        let input_l = left[index];
        let input_r = right[index];
        buffer_l[write_position] = input_l;
        buffer_r[write_position] = input_r;

        let mut wet_l = 0.0_f32;
        let mut wet_r = 0.0_f32;
        for (channel, (buffer, input, wet)) in [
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
                taps += buffer[first] * (1.0 - fraction) + buffer[second] * fraction;
                let delta = tau * (rate + voice as f64 * 0.02) / sample_rate_f;
                *phase = (current + delta).rem_euclid(tau);
            }
            // Mirrors fundsp's chorus: 20% direct + 20% of each of four taps.
            *wet = 0.2 * input + 0.2 * taps;
        }
        left[index] = input_l * dry + wet_l * mix;
        right[index] = input_r * dry + wet_r * mix;
        write_position = (write_position + 1) % buffer_len;
    }
}

/// Dynamic linked stereo look-ahead limiter used when attack or release is automated.
/// Its look-ahead length is the maximum attack time seen in the lane, so the follower has
/// enough warning to keep peaks under the ceiling; output is centered around unity gain.
#[allow(clippy::too_many_arguments)]
fn process_dynamic_limiter(
    base_attack: f64,
    base_release: f64,
    lanes: &HashMap<String, ParamLane>,
    tempo: f64,
    sample_rate: u32,
    left: &mut [f32],
    right: &mut [f32],
) {
    if left.is_empty() {
        return;
    }
    let sample_rate_f = sample_rate as f64;
    let mut max_attack = base_attack.clamp(0.001, 0.5);
    if lanes.contains_key("attack") {
        for index in 0..left.len() {
            let attack = lane_value(lanes, "attack", index, tempo, sample_rate, base_attack)
                .clamp(0.001, 0.5);
            max_attack = max_attack.max(attack);
        }
    }
    let lookahead = std::cmp::Ord::max((max_attack * sample_rate_f).ceil() as usize, 1);
    let mut delay_l = vec![0.0_f32; lookahead];
    let mut delay_r = vec![0.0_f32; lookahead];
    let mut peaks: VecDeque<(usize, f32)> = VecDeque::with_capacity(lookahead);
    let mut envelope = 1.0_f32;

    for index in 0..left.len() {
        let peak = left[index].abs().max(right[index].abs());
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
        delay_l[write] = left[index];
        delay_r[write] = right[index];

        if index < lookahead {
            if index + 1 == lookahead {
                let window_peak = peaks.front().map_or(0.0, |&(_, value)| value);
                envelope = (window_peak * 1.10).max(1.0);
            }
            left[index] = 0.0;
            right[index] = 0.0;
            continue;
        }

        let window_peak = peaks.front().map_or(0.0, |&(_, value)| value);
        let target = (window_peak * 1.10).max(1.0);
        let attack =
            lane_value(lanes, "attack", index, tempo, sample_rate, base_attack).clamp(0.001, 0.5);
        let release =
            lane_value(lanes, "release", index, tempo, sample_rate, base_release).clamp(0.01, 5.0);
        let time_constant = if target > envelope {
            attack * 0.4
        } else {
            release * 0.4
        };
        let coefficient = 1.0 - (-1.0 / (time_constant * sample_rate_f)).exp() as f32;
        envelope += (target - envelope) * coefficient;
        let gain = 1.0 / envelope.max(1e-6);
        left[index] = (delayed_l * gain).clamp(-1.0, 1.0);
        right[index] = (delayed_r * gain).clamp(-1.0, 1.0);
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
