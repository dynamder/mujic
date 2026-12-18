//! VST3 instrument hosting behind a small backend boundary.
//!
//! Only this module tree talks to `vst3-host`; the rest of the engine deals in
//! [`VstInstrument`], plain parameter metadata and sample-frame notes. The VST3 backend
//! renders offline in fixed-size blocks with sample-accurate note/control/parameter
//! scheduling, note expressions, latency compensation and a tail allowance so releases and
//! effects can ring out.
//!
//! Process isolation is enabled by default through the sibling `vst3-host-helper` process
//! so plugin crashes cannot kill the host; set `MUJIC_VST3_PROCESS_ISOLATION=0` to host
//! in-process. API errors, process failures and non-finite output are reported clearly, and
//! only mono or stereo instrument outputs are hosted.

use std::path::Path;

use anyhow::{ensure, Result};

use crate::automation::ParamLane;
use crate::music::{TimedControl, TimedNote, VstParamRef};

mod expressions;
mod host;
mod params;
mod render;

pub use expressions::VstNoteExpressionInfo;
pub use host::VstHostInfo;
pub use params::{parameter_label, resolve_parameter_ref, VstParameterInfo};

use host::{Vst3Backend, VstBackend};
use params::missing_parameter_error;

/// Maximum frames handed to the plugin in one processing call.
pub const VST3_BLOCK_SIZE: usize = 512;
/// How often parameter automation values are queued inside one block.
pub const VST3_AUTOMATION_INTERVAL: usize = 64;
/// Tail allowance for instruments that report no tail (release envelopes are patch-dependent).
pub const VST3_DEFAULT_TAIL_SECONDS: f64 = 3.0;
/// Conservative finite bound for plugins that report an infinite tail.
pub const VST3_INFINITE_TAIL_SECONDS: f64 = 5.0;

/// Notes, MIDI control events and parameter automation for one offline track render.
#[derive(Clone, Copy)]
pub struct VstRenderRequest<'a> {
    pub notes: &'a [TimedNote],
    pub controls: &'a [TimedControl],
    pub param_lanes: &'a [(u32, ParamLane)],
    pub tempo: f64,
}

/// A loaded VST3 instrument instance.
pub struct VstInstrument {
    backend: Box<dyn VstBackend>,
    sample_rate: u32,
}

impl VstInstrument {
    /// Load and validate an instrument. `sample_rate` and `tempo` configure the hosted
    /// plugin for the offline render; the instance starts in VST3 offline processing mode.
    pub fn load(path: &Path, sample_rate: u32, tempo: f64) -> Result<Self> {
        let backend = Vst3Backend::load(path, sample_rate, VST3_BLOCK_SIZE, tempo)?;
        Ok(Self {
            backend: Box::new(backend),
            sample_rate,
        })
    }

    pub fn info(&self) -> &VstHostInfo {
        self.backend.info()
    }

    pub fn parameters(&self) -> &[VstParameterInfo] {
        self.backend.parameters()
    }

    /// Per-note expression dimensions advertised by this plugin (empty when unsupported).
    pub fn note_expressions(&self) -> &[VstNoteExpressionInfo] {
        self.backend.note_expressions()
    }

    /// OS process id of the isolation helper, or `None` when hosted in-process.
    pub fn helper_pid(&self) -> Option<u32> {
        self.backend.helper_pid()
    }

    /// Resolve a parameter reference to its stable VST3 parameter ID.
    pub fn resolve_parameter(&self, reference: &VstParamRef) -> Result<u32> {
        resolve_parameter_ref(self.backend.parameters(), reference)
    }

    /// Load a `.vstpreset` or host preset JSON asset into the instance.
    pub fn load_preset(&mut self, path: &Path) -> Result<()> {
        self.backend.load_preset(path)?;
        self.backend.reload_parameters()
    }

    /// Explicitly snapshot the current plugin state to a `.vstpreset` or host preset JSON
    /// asset. Nothing is ever written back to project source automatically.
    pub fn save_preset(&mut self, path: &Path) -> Result<()> {
        self.backend.save_preset(path)
    }

    /// Validate and apply one source-level parameter override (normalized 0..=1).
    pub fn apply_parameter_override(&mut self, reference: &VstParamRef, value: f64) -> Result<u32> {
        let id = self.resolve_parameter(reference)?;
        self.set_parameter(id, value)?;
        Ok(id)
    }

    /// Validate and set a parameter by stable ID (normalized 0..=1).
    pub fn set_parameter(&mut self, id: u32, value: f64) -> Result<()> {
        ensure!(
            value.is_finite() && (0.0..=1.0).contains(&value),
            "VST parameter {id} value must be finite and in 0..=1, got {value}"
        );
        let parameter = self
            .backend
            .parameters()
            .iter()
            .find(|parameter| parameter.id == id)
            .ok_or_else(|| missing_parameter_error(self.backend.parameters(), id))?;
        ensure!(
            !parameter.read_only,
            "VST parameter {} is read-only",
            parameter_label(parameter)
        );
        self.backend.set_parameter(id, value)
    }

    /// Refresh cached parameter metadata/current values from the plugin.
    pub fn reload_parameters(&mut self) -> Result<()> {
        self.backend.reload_parameters()
    }

    /// Plugin-reported processing latency in samples.
    pub fn latency_samples(&self) -> u32 {
        self.backend.latency_samples()
    }

    /// Additional audio seconds to render after the session timeline ends.
    pub fn tail_seconds(&self) -> f64 {
        let tail = self.backend.tail_samples();
        if tail == 0 {
            VST3_DEFAULT_TAIL_SECONDS
        } else if tail == u32::MAX {
            VST3_INFINITE_TAIL_SECONDS
        } else {
            tail as f64 / self.sample_rate as f64 + 0.25
        }
    }

    /// Render the instrument into `left`/`right` (len >= `total_frames`), compensating its
    /// reported latency so output lines up with the session timeline.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        notes: &[TimedNote],
        controls: &[TimedControl],
        param_lanes: &[(u32, ParamLane)],
        tempo: f64,
        total_frames: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<()> {
        ensure!(
            left.len() >= total_frames && right.len() >= total_frames,
            "internal error: VST track buffers are shorter than the render length"
        );
        self.backend.render(
            VstRenderRequest {
                notes,
                controls,
                param_lanes,
                tempo,
            },
            total_frames,
            left,
            right,
        )
    }
}
