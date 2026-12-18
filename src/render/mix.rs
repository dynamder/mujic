use std::collections::HashMap;
use std::f64::consts::FRAC_PI_4;

use anyhow::{anyhow, bail, ensure, Context, Result};

use crate::automation::ParamLane;
use crate::effects;
use crate::music::{Session, MASTER_BUS};
use crate::soundfont;

use super::prepare::{prepare, PreparedSession, PreparedSource, PreparedTrack};
use super::{RenderRange, RenderReport};

const AUDIBLE_THRESHOLD: f32 = 1e-4;
const CEILING: f32 = 0.97;

struct StripContext<'a> {
    gain: f64,
    pan: f64,
    gain_lane: Option<&'a ParamLane>,
    pan_lane: Option<&'a ParamLane>,
    tempo: f64,
    sample_rate: u32,
}

fn apply_strip(left: &mut [f32], right: &mut [f32], strip: StripContext<'_>) {
    if strip.gain_lane.is_none() && strip.pan_lane.is_none() {
        effects::apply_gain_pan(left, right, strip.gain, strip.pan);
        return;
    }
    for (index, (left_sample, right_sample)) in left.iter_mut().zip(right.iter_mut()).enumerate() {
        let frame_gain = strip.gain_lane.map_or(strip.gain, |lane| {
            lane.value_at_frame(index, strip.tempo, strip.sample_rate, strip.gain)
        });
        let frame_pan = strip.pan_lane.map_or(strip.pan, |lane| {
            lane.value_at_frame(index, strip.tempo, strip.sample_rate, strip.pan)
        });
        let angle = (frame_pan.clamp(-1.0, 1.0) + 1.0) * FRAC_PI_4;
        *left_sample *= (angle.cos() * frame_gain) as f32;
        *right_sample *= (angle.sin() * frame_gain) as f32;
    }
}

pub(super) fn render_samples_with_range(
    session: &Session,
    project_root: &std::path::Path,
    sample_rate: u32,
    range: Option<RenderRange>,
) -> Result<(Vec<f32>, Vec<f32>, RenderReport)> {
    let mut prepared = prepare(session, project_root, sample_rate)?;
    let sample_rate_f = sample_rate as f64;
    let full_frames = prepared.total_frames;
    let (window_start, render_frames, exact_duration) =
        window_bounds(range, full_frames, sample_rate_f)?;
    let total_frames = render_frames;

    let mut bus_buffers = create_bus_buffers(&prepared, total_frames);
    let tempo = prepared.tempo;
    render_tracks(
        &mut prepared.tracks,
        tempo,
        sample_rate,
        total_frames,
        &mut bus_buffers,
    )?;
    render_buses(&prepared, sample_rate, &mut bus_buffers)?;
    let (master_left, master_right) = render_master(&prepared, sample_rate, &mut bus_buffers)?;
    validate_finite(&master_left, &master_right)?;

    let (mut left, mut right) = match range {
        None => (master_left, master_right),
        Some(_) => (
            master_left[window_start..total_frames].to_vec(),
            master_right[window_start..total_frames].to_vec(),
        ),
    };
    let span_frames = (prepared.inspection.span_seconds * sample_rate_f).ceil() as usize + 1;
    let relative_span_frames = span_frames.saturating_sub(window_start);
    let (peak_before, normalized, peak, frames) =
        finalize_take(&mut left, &mut right, relative_span_frames, exact_duration);

    let report = RenderReport {
        sample_rate,
        frames,
        seconds: frames as f64 / sample_rate_f,
        peak,
        peak_before_normalize: peak_before,
        normalized,
    };
    Ok((left, right, report))
}

fn window_bounds(
    range: Option<RenderRange>,
    full_frames: usize,
    sample_rate_f: f64,
) -> Result<(usize, usize, bool)> {
    match range {
        None => Ok((0, full_frames, false)),
        Some(range) => {
            ensure!(
                range.start_seconds.is_finite() && range.start_seconds >= 0.0,
                "render range start must be a finite non-negative number of seconds, got {}",
                range.start_seconds
            );
            if let Some(duration) = range.duration_seconds {
                ensure!(
                    duration.is_finite() && duration > 0.0,
                    "render range duration must be a finite positive number of seconds, got {duration}"
                );
            }
            let start_frame = (range.start_seconds * sample_rate_f).round() as usize;
            ensure!(
                start_frame < full_frames,
                "render range start {:.3}s is beyond the session render length {:.3}s",
                range.start_seconds,
                full_frames as f64 / sample_rate_f
            );
            let end_frame = match range.duration_seconds {
                Some(duration) => {
                    let frames = ((duration * sample_rate_f).round() as usize).max(1);
                    start_frame.saturating_add(frames).min(full_frames)
                }
                None => full_frames,
            };
            ensure!(end_frame > start_frame, "render range is empty");
            Ok((start_frame, end_frame, range.duration_seconds.is_some()))
        }
    }
}

fn create_bus_buffers(
    prepared: &PreparedSession,
    total_frames: usize,
) -> HashMap<String, (Vec<f32>, Vec<f32>)> {
    let mut bus_buffers = HashMap::new();
    for bus in &prepared.buses {
        bus_buffers.insert(
            bus.name.clone(),
            (vec![0.0_f32; total_frames], vec![0.0_f32; total_frames]),
        );
    }
    bus_buffers.insert(
        MASTER_BUS.to_string(),
        (vec![0.0_f32; total_frames], vec![0.0_f32; total_frames]),
    );
    bus_buffers
}

fn render_tracks(
    tracks: &mut [PreparedTrack],
    tempo: f64,
    sample_rate: u32,
    total_frames: usize,
    bus_buffers: &mut HashMap<String, (Vec<f32>, Vec<f32>)>,
) -> Result<()> {
    for track in tracks {
        let mut track_left = vec![0.0_f32; total_frames];
        let mut track_right = vec![0.0_f32; total_frames];
        render_track_source(
            &mut track.source,
            &track.name,
            tempo,
            sample_rate,
            total_frames,
            &mut track_left,
            &mut track_right,
        )?;

        effects::process_chain_automated(
            &track.fx,
            &track.fx_automation,
            tempo,
            sample_rate,
            &mut track_left,
            &mut track_right,
        )
        .with_context(|| format!("processing effects on track `{}`", track.name))?;
        apply_strip(
            &mut track_left,
            &mut track_right,
            StripContext {
                gain: track.gain,
                pan: track.pan,
                gain_lane: track.gain_lane.as_ref(),
                pan_lane: track.pan_lane.as_ref(),
                tempo,
                sample_rate,
            },
        );

        let destination = bus_buffers.get_mut(&track.bus).ok_or_else(|| {
            anyhow!(
                "track `{}` routes to unknown bus `{}`",
                track.name,
                track.bus
            )
        })?;
        add_into(destination, &track_left, &track_right);
    }
    Ok(())
}

fn render_track_source(
    source: &mut PreparedSource,
    track_name: &str,
    tempo: f64,
    sample_rate: u32,
    total_frames: usize,
    left: &mut [f32],
    right: &mut [f32],
) -> Result<()> {
    match source {
        PreparedSource::MidiSoundFont {
            source,
            soundfont,
            notes,
            controls,
        } => {
            soundfont::render_notes(
                source,
                soundfont,
                notes,
                controls,
                sample_rate,
                total_frames,
                left,
                right,
            )
            .with_context(|| format!("rendering SoundFont track `{track_name}`"))?;
        }
        PreparedSource::MidiVst {
            instrument,
            notes,
            controls,
            param_lanes,
        } => {
            if !notes.is_empty() {
                instrument
                    .render(
                        notes,
                        controls,
                        param_lanes,
                        tempo,
                        total_frames,
                        left,
                        right,
                    )
                    .with_context(|| format!("rendering VST3 track `{track_name}`"))?;
            }
        }
        PreparedSource::Audio { clips } => {
            for clip in clips {
                let asset = &clip.asset;
                if clip.offset_frames >= asset.frames() {
                    continue;
                }
                let available = asset.frames() - clip.offset_frames;
                let frames = clip
                    .length_frames
                    .min(available)
                    .min(total_frames.saturating_sub(clip.start_frame));
                let gain = clip.gain as f32;
                for index in 0..frames {
                    let source_index = clip.offset_frames + index;
                    let target_index = clip.start_frame + index;
                    left[target_index] += asset.left[source_index] * gain;
                    right[target_index] += asset.right[source_index] * gain;
                }
            }
        }
    }
    Ok(())
}

fn render_buses(
    prepared: &PreparedSession,
    sample_rate: u32,
    bus_buffers: &mut HashMap<String, (Vec<f32>, Vec<f32>)>,
) -> Result<()> {
    // Children before parents: process each bus, then sum it into its parent.
    for bus_name in &prepared.bus_order {
        let bus = prepared
            .buses
            .iter()
            .find(|bus| &bus.name == bus_name)
            .ok_or_else(|| anyhow!("internal error: prepared bus `{bus_name}` is missing"))?;
        let (mut left, mut right) = bus_buffers
            .remove(bus_name)
            .ok_or_else(|| anyhow!("internal error: buffer for bus `{bus_name}` is missing"))?;
        effects::process_chain_automated(
            &bus.fx,
            &bus.fx_automation,
            prepared.tempo,
            sample_rate,
            &mut left,
            &mut right,
        )
        .with_context(|| format!("processing effects on bus `{}`", bus.name))?;
        apply_strip(
            &mut left,
            &mut right,
            StripContext {
                gain: bus.gain,
                pan: bus.pan,
                gain_lane: bus.gain_lane.as_ref(),
                pan_lane: bus.pan_lane.as_ref(),
                tempo: prepared.tempo,
                sample_rate,
            },
        );

        let parent = bus_buffers.get_mut(&bus.parent).ok_or_else(|| {
            anyhow!(
                "bus `{}` routes to unknown parent `{}`",
                bus.name,
                bus.parent
            )
        })?;
        add_into(parent, &left, &right);
    }
    Ok(())
}

fn render_master(
    prepared: &PreparedSession,
    sample_rate: u32,
    bus_buffers: &mut HashMap<String, (Vec<f32>, Vec<f32>)>,
) -> Result<(Vec<f32>, Vec<f32>)> {
    let (mut master_left, mut master_right) = bus_buffers
        .remove(MASTER_BUS)
        .ok_or_else(|| anyhow!("internal error: master bus buffer is missing"))?;
    effects::process_chain_automated(
        &prepared.master_fx,
        &prepared.master_fx_automation,
        prepared.tempo,
        sample_rate,
        &mut master_left,
        &mut master_right,
    )
    .context("processing effects on the master bus")?;
    Ok((master_left, master_right))
}

fn add_into(destination: &mut (Vec<f32>, Vec<f32>), left: &[f32], right: &[f32]) {
    for ((destination_left, destination_right), (left, right)) in destination
        .0
        .iter_mut()
        .zip(destination.1.iter_mut())
        .zip(left.iter().zip(right.iter()))
    {
        *destination_left += left;
        *destination_right += right;
    }
}

fn validate_finite(left: &[f32], right: &[f32]) -> Result<()> {
    for index in 0..left.len() {
        let l = left[index];
        let r = right[index];
        if !l.is_finite() || !r.is_finite() {
            bail!(
                "render produced a non-finite sample at frame {index}; check effect parameters and SoundFont/VST output"
            );
        }
    }
    Ok(())
}

fn finalize_take(
    left: &mut Vec<f32>,
    right: &mut Vec<f32>,
    relative_span_frames: usize,
    exact_duration: bool,
) -> (f32, bool, f32, usize) {
    let length = left.len();
    let mut peak_before = 0.0_f32;
    let mut last_audible = 0usize;
    if exact_duration {
        for (l, r) in left.iter().zip(right.iter()) {
            peak_before = peak_before.max(l.abs()).max(r.abs());
        }
    } else {
        for index in 0..length {
            let l = left[index];
            let r = right[index];
            peak_before = peak_before.max(l.abs()).max(r.abs());
            if l.abs() > AUDIBLE_THRESHOLD || r.abs() > AUDIBLE_THRESHOLD {
                last_audible = index;
            }
        }
    }
    let normalized = peak_before > CEILING;
    if normalized {
        let scale = CEILING / peak_before;
        for sample in left.iter_mut().chain(right.iter_mut()) {
            *sample *= scale;
        }
    }
    let peak = if normalized { CEILING } else { peak_before };
    let frames = if exact_duration {
        length
    } else {
        // Trim only excess silence after both the session span and the last audible sample.
        let frames = (last_audible + 1)
            .max(relative_span_frames.min(length))
            .max(1)
            .min(length);
        left.truncate(frames);
        right.truncate(frames);
        frames
    };
    (peak_before, normalized, peak, frames)
}
