use std::path::Path;

use anyhow::{anyhow, bail, ensure, Context, Result};
use vst3_host::audio::AudioBuffers;
use vst3_host::plugin::{Plugin, ProcessMode};
use vst3_host::Vst3Host;

use super::expressions::{from_host_note_expression, VstNoteExpressionInfo};
use super::params::{
    from_host_parameter, missing_parameter_error, parameter_label, VstParameterInfo,
};
use super::render::render_blocks;
use super::VstRenderRequest;

/// Backend-neutral plugin metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct VstHostInfo {
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub uid: String,
    pub category: String,
    pub audio_input_buses: u32,
    pub audio_output_buses: u32,
    pub output_channels: usize,
    pub has_midi_input: bool,
    pub has_midi_output: bool,
    pub has_gui: bool,
}

/// Backend abstraction so a future CLAP/other host can sit beside the VST3 backend.
pub(super) trait VstBackend {
    fn info(&self) -> &VstHostInfo;
    fn parameters(&self) -> &[VstParameterInfo];
    fn note_expressions(&self) -> &[VstNoteExpressionInfo];
    fn helper_pid(&self) -> Option<u32>;
    fn reload_parameters(&mut self) -> Result<()>;
    fn load_preset(&mut self, path: &Path) -> Result<()>;
    fn save_preset(&mut self, path: &Path) -> Result<()>;
    fn set_parameter(&mut self, id: u32, value: f64) -> Result<()>;
    fn latency_samples(&self) -> u32;
    fn tail_samples(&self) -> u32;
    fn render(
        &mut self,
        request: VstRenderRequest<'_>,
        total_frames: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<()>;
}

pub(super) struct Vst3Backend {
    pub(super) plugin: Plugin,
    pub(super) info: VstHostInfo,
    pub(super) parameters: Vec<VstParameterInfo>,
    pub(super) note_expressions: Vec<VstNoteExpressionInfo>,
    pub(super) output_channels: usize,
    pub(super) sample_rate: u32,
    pub(super) block_size: usize,
    pub(super) pending_parameters: bool,
}

/// Process isolation is on by default: plugins run in the sibling `vst3-host-helper`
/// process so a hard crash (segfault/abort) cannot kill the host. Set
/// `MUJIC_VST3_PROCESS_ISOLATION=0` (or `in-process`) to host in-process instead, for example
/// when the helper binary is not deployed beside `mujic`.
fn process_isolation_enabled() -> bool {
    match std::env::var("MUJIC_VST3_PROCESS_ISOLATION") {
        Ok(value) => !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no" | "in-process" | "inprocess"
        ),
        Err(_) => true,
    }
}

impl Vst3Backend {
    pub(super) fn load(
        path: &Path,
        sample_rate: u32,
        block_size: usize,
        tempo: f64,
    ) -> Result<Self> {
        ensure!(
            path.exists(),
            "VST3 plugin path does not exist: {}",
            path.display()
        );
        let mut builder = Vst3Host::builder()
            .sample_rate(sample_rate as f64)
            .block_size(block_size)
            .input_channels(0)
            .output_channels(2)
            .tempo(tempo)
            .time_signature(4, 4);
        let isolation = process_isolation_enabled();
        if isolation {
            builder = builder.with_process_isolation(true);
        }
        let mut host = builder
            .build()
            .with_context(|| format!("failed to configure VST3 host for {}", path.display()))?;
        let mut plugin = host.load_plugin(path).with_context(|| {
            if isolation {
                format!(
                    "failed to load VST3 plugin {} in the isolated helper process (build all binaries or set MUJIC_VST3_PROCESS_ISOLATION=0 to host in-process)",
                    path.display()
                )
            } else {
                format!("failed to load VST3 plugin {}", path.display())
            }
        })?;
        plugin
            .set_process_mode(ProcessMode::Offline)
            .with_context(|| {
                format!(
                    "VST3 plugin {} rejected offline processing mode",
                    path.display()
                )
            })?;

        let raw_info = plugin.info().clone();
        ensure!(
            raw_info.has_midi_input,
            "VST3 plugin `{}` ({}) has no MIDI input; mujic MIDI tracks need a VST3 instrument",
            raw_info.name,
            path.display()
        );
        let output_channels = plugin.output_channel_count();
        ensure!(
            output_channels == 1 || output_channels == 2,
            "VST3 plugin `{}` has {output_channels} active output channels; mujic currently hosts mono or stereo instrument outputs",
            raw_info.name
        );
        let info = VstHostInfo {
            name: raw_info.name,
            vendor: raw_info.vendor,
            version: raw_info.version,
            uid: raw_info.uid,
            category: raw_info.category,
            audio_input_buses: raw_info.audio_inputs,
            audio_output_buses: raw_info.audio_outputs,
            output_channels,
            has_midi_input: raw_info.has_midi_input,
            has_midi_output: raw_info.has_midi_output,
            has_gui: raw_info.has_gui,
        };
        let parameters = plugin
            .get_parameters()
            .with_context(|| format!("failed to enumerate parameters of `{}`", info.name))?
            .into_iter()
            .map(from_host_parameter)
            .collect();
        // Not every VST3 plugin implements INoteExpressionController; treat absence as
        // "no dimensions" rather than failing the load.
        let note_expressions = plugin
            .note_expressions()
            .unwrap_or_default()
            .into_iter()
            .filter_map(from_host_note_expression)
            .collect();

        Ok(Self {
            plugin,
            info,
            parameters,
            note_expressions,
            output_channels,
            sample_rate,
            block_size,
            pending_parameters: false,
        })
    }

    /// Push parameter changes queued by `set_parameter` into the processor with a zero-sample
    /// VST3 flush, so state saves capture them without advancing DSP history.
    fn flush_pending_parameters(&mut self) -> Result<()> {
        if !self.pending_parameters {
            return Ok(());
        }
        let was_processing = self.plugin.is_processing();
        if !was_processing {
            self.plugin.start_processing().with_context(|| {
                format!("failed to start VST3 plugin `{}` for flush", self.info.name)
            })?;
        }
        let mut buffers = AudioBuffers::new(0, self.output_channels, 0, self.sample_rate as f64);
        let result = self.plugin.process_audio(&mut buffers);
        let stopped = if was_processing {
            Ok(())
        } else {
            self.plugin.stop_processing().with_context(|| {
                format!(
                    "failed to stop VST3 plugin `{}` after flush",
                    self.info.name
                )
            })
        };
        result.with_context(|| {
            format!(
                "VST3 plugin `{}` failed while flushing queued parameter changes",
                self.info.name
            )
        })?;
        stopped?;
        self.pending_parameters = false;
        Ok(())
    }
}

enum PresetFormat {
    VstPreset,
    Json,
}

fn preset_format(path: &Path) -> Result<PresetFormat> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("vstpreset") => Ok(PresetFormat::VstPreset),
        Some("json") => Ok(PresetFormat::Json),
        _ => bail!(
            "unsupported VST3 preset file `{}`: expected a .vstpreset or .json preset",
            path.display()
        ),
    }
}

impl VstBackend for Vst3Backend {
    fn info(&self) -> &VstHostInfo {
        &self.info
    }

    fn parameters(&self) -> &[VstParameterInfo] {
        &self.parameters
    }

    fn note_expressions(&self) -> &[VstNoteExpressionInfo] {
        &self.note_expressions
    }

    fn helper_pid(&self) -> Option<u32> {
        self.plugin.isolation_pid()
    }

    fn reload_parameters(&mut self) -> Result<()> {
        let parameters = self
            .plugin
            .get_parameters()
            .with_context(|| format!("failed to refresh parameters of `{}`", self.info.name))?;
        self.parameters = parameters.into_iter().map(from_host_parameter).collect();
        Ok(())
    }

    fn load_preset(&mut self, path: &Path) -> Result<()> {
        ensure!(
            path.is_file(),
            "VST3 preset file does not exist: {}",
            path.display()
        );
        match preset_format(path)? {
            PresetFormat::VstPreset => self
                .plugin
                .load_vstpreset(path)
                .with_context(|| format!("failed to load VST3 preset {}", path.display()))?,
            PresetFormat::Json => self
                .plugin
                .load_preset(path)
                .with_context(|| format!("failed to load VST3 preset {}", path.display()))?,
        }
        Ok(())
    }

    fn save_preset(&mut self, path: &Path) -> Result<()> {
        self.flush_pending_parameters()?;
        match preset_format(path)? {
            PresetFormat::VstPreset => self
                .plugin
                .save_vstpreset(path)
                .with_context(|| format!("failed to save VST3 preset {}", path.display()))?,
            PresetFormat::Json => self
                .plugin
                .save_preset(path)
                .with_context(|| format!("failed to save VST3 preset {}", path.display()))?,
        }
        Ok(())
    }

    fn set_parameter(&mut self, id: u32, value: f64) -> Result<()> {
        let parameter = self
            .parameters
            .iter()
            .find(|parameter| parameter.id == id)
            .ok_or_else(|| missing_parameter_error(&self.parameters, id))?;
        ensure!(
            !parameter.read_only,
            "VST parameter {} is read-only",
            parameter_label(parameter)
        );
        self.plugin.set_parameter(id, value).with_context(|| {
            format!(
                "failed to set VST parameter {} to {value}",
                parameter_label(parameter)
            )
        })?;
        self.pending_parameters = true;
        Ok(())
    }

    fn latency_samples(&self) -> u32 {
        self.plugin.latency_samples()
    }

    fn tail_samples(&self) -> u32 {
        self.plugin.tail_samples()
    }

    fn render(
        &mut self,
        request: VstRenderRequest<'_>,
        total_frames: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<()> {
        if total_frames == 0 {
            return Ok(());
        }
        let latency = self.plugin.latency_samples() as usize;
        let raw_frames = total_frames
            .checked_add(latency)
            .ok_or_else(|| anyhow!("VST render length overflow"))?;
        // Keep the allocation bounded even if a misbehaving plugin reports an absurd latency.
        ensure!(
            raw_frames <= 48_000 * 60 * 60,
            "VST3 plugin `{}` reports {latency} samples of latency, which exceeds the render safety limit",
            self.info.name
        );

        self.plugin
            .start_processing()
            .with_context(|| format!("failed to start VST3 plugin `{}`", self.info.name))?;
        let result = render_blocks(self, request, total_frames, latency, left, right);
        let stopped = self
            .plugin
            .stop_processing()
            .with_context(|| format!("failed to stop VST3 plugin `{}`", self.info.name));
        result?;
        stopped?;
        Ok(())
    }
}
