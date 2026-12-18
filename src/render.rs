//! Validation, scheduling, bus mixing and offline rendering for the DAW-shaped `Session`.
//!
//! Signal flow:
//!   MIDI clips -> SoundFont (rustysynth) ┐
//!   audio clips -> hound + rubato       ┴> track FX (fundsp) -> gain/pan -> bus
//!   bus -> bus FX -> gain/pan -> parent bus ... -> master FX -> WAV (hound)
//!
//! The public API lives here; `prepare` validates and builds the render graph, `automation`
//! prepares parameter lanes, `mix` renders and finalizes the output, and `validate` holds
//! reusable session/event checks.

use std::path::Path;

use anyhow::{Context, Result};

use crate::audio::{write_wav_stereo, DEFAULT_SAMPLE_RATE};
use crate::music::Session;

mod automation;
mod mix;
mod prepare;
mod util;
mod validate;

/// Safety limit for the prototype's offline renderer.
pub const MAX_RENDER_SECONDS: f64 = 900.0;

#[derive(Clone, Debug)]
pub struct BusSummary {
    pub name: String,
    pub parent: String,
    pub fx: Vec<String>,
    pub gain: f64,
    pub pan: f64,
}

#[derive(Clone, Debug)]
pub struct TrackSummary {
    pub name: String,
    pub kind: &'static str,
    pub clips: usize,
    pub notes: usize,
    pub dropped_notes: usize,
    pub trimmed_notes: usize,
    pub controls: usize,
    pub dropped_controls: usize,
    pub source: String,
    pub bus: String,
    pub fx: Vec<String>,
    pub gain: f64,
    pub pan: f64,
}

#[derive(Clone, Debug)]
pub struct Inspection {
    pub tempo: f64,
    /// End of the MIDI timeline in beats.
    pub midi_beats: crate::music::Beat,
    pub midi_beats_text: String,
    /// MIDI timeline converted to seconds at the session tempo.
    pub midi_span_seconds: f64,
    /// End of the audio timeline in real seconds (independent of tempo).
    pub audio_span_seconds: f64,
    /// The longer of the MIDI and audio timelines, in seconds.
    pub span_seconds: f64,
    pub render_seconds: f64,
    pub sample_rate: u32,
    pub master_fx: Vec<String>,
    pub buses: Vec<BusSummary>,
    pub tracks: Vec<TrackSummary>,
    pub automation_events: usize,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct RenderReport {
    pub sample_rate: u32,
    pub frames: usize,
    pub seconds: f64,
    pub peak: f32,
    pub peak_before_normalize: f32,
    pub normalized: bool,
}

impl RenderReport {
    pub fn peak_dbfs(&self) -> f64 {
        linear_to_dbfs(self.peak)
    }

    pub fn peak_before_normalize_dbfs(&self) -> f64 {
        linear_to_dbfs(self.peak_before_normalize)
    }
}

pub fn linear_to_dbfs(linear: f32) -> f64 {
    if linear <= 0.0 {
        f64::NEG_INFINITY
    } else {
        20.0 * (linear as f64).log10()
    }
}

/// Validate and inspect a session without rendering audio. Audio clips and SoundFonts are
/// opened and checked so errors surface before any output file is created.
pub fn inspect(session: &Session, project_root: &Path, sample_rate: u32) -> Result<Inspection> {
    Ok(prepare::prepare(session, project_root, sample_rate)?.inspection)
}

/// Optional output window for partial rendering. `start_seconds` is relative to session start;
/// `duration_seconds = None` renders from the start position to the natural end.
#[derive(Clone, Copy, Debug)]
pub struct RenderRange {
    pub start_seconds: f64,
    pub duration_seconds: Option<f64>,
}

/// Render a session offline and return the complete stereo mix plus a report.
pub fn render_samples(
    session: &Session,
    project_root: &Path,
    sample_rate: u32,
) -> Result<(Vec<f32>, Vec<f32>, RenderReport)> {
    mix::render_samples_with_range(session, project_root, sample_rate, None)
}

/// Render a bounded timeline window. Processing still starts at frame zero (so effect state
/// and held notes before the window are exact); buffers stop at the window end and only the
/// requested slice is returned, making `--from/--duration` previews cheaper than full builds.
pub fn render_range(
    session: &Session,
    project_root: &Path,
    sample_rate: u32,
    range: RenderRange,
) -> Result<(Vec<f32>, Vec<f32>, RenderReport)> {
    mix::render_samples_with_range(session, project_root, sample_rate, Some(range))
}

/// Render and write the mix to a 16-bit stereo WAV file via hound.
pub fn render_to_wav(session: &Session, project_root: &Path, path: &Path) -> Result<RenderReport> {
    let (left, right, report) = render_samples(session, project_root, DEFAULT_SAMPLE_RATE)?;
    write_wav_stereo(path, report.sample_rate, &left, &right)
        .with_context(|| format!("failed to write WAV to {}", path.display()))?;
    Ok(report)
}

/// Render a bounded timeline window and write it to a 16-bit stereo WAV file via hound.
pub fn render_range_to_wav(
    session: &Session,
    project_root: &Path,
    path: &Path,
    range: RenderRange,
) -> Result<RenderReport> {
    let (left, right, report) = render_range(session, project_root, DEFAULT_SAMPLE_RATE, range)?;
    write_wav_stereo(path, report.sample_rate, &left, &right)
        .with_context(|| format!("failed to write WAV to {}", path.display()))?;
    Ok(report)
}
