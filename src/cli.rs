//! Command-line interface: `mujic new`, `check`, `build`, `play`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use clap::{Parser, Subcommand};

use crate::align;
use crate::analyze::{self, AudioAnalysis};
use crate::audio::{self, DEFAULT_SAMPLE_RATE};
use crate::project;
use crate::render::{self, BusSummary, Inspection, RenderRange, RenderReport, TrackSummary};
use crate::watch;

#[derive(Parser)]
#[command(
    name = "mujic",
    version,
    about = "A Cargo-shaped music project tool with a Scheme front end and a Rust DAW-style offline engine",
    arg_required_else_help = true
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Create a new music package with a Cargo-like layout
    New {
        /// Directory to create (the last path component becomes the package name)
        path: PathBuf,
    },
    /// Evaluate and validate a music package without rendering audio
    Check {
        /// Project directory (or a directory inside the project)
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// Render a music package offline to target/<package>.wav
    Build {
        /// Project directory (or a directory inside the project)
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Write the WAV to this path instead of target/<package>.wav
        #[arg(short, long, value_name = "FILE")]
        out: Option<PathBuf>,
        /// Start rendering the output window at SECONDS (still processes earlier effects/state)
        #[arg(long, value_name = "SECONDS")]
        from: Option<f64>,
        /// Length of the rendered output window in seconds
        #[arg(long, value_name = "SECONDS")]
        duration: Option<f64>,
    },
    /// Build a music package and open the WAV with the system audio player
    Play {
        /// Project directory (or a directory inside the project)
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Play a preview starting at SECONDS (writes target/<package>.preview.wav)
        #[arg(long, value_name = "SECONDS")]
        from: Option<f64>,
        /// Preview length in seconds
        #[arg(long, value_name = "SECONDS")]
        duration: Option<f64>,
    },
    /// Watch project files and rebuild a preview when Scheme sources or assets change
    Watch {
        /// Project directory (or a directory inside the project)
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Preview window start in seconds
        #[arg(long, value_name = "SECONDS")]
        from: Option<f64>,
        /// Preview window length in seconds
        #[arg(long, value_name = "SECONDS")]
        duration: Option<f64>,
        /// Polling interval in milliseconds
        #[arg(long, default_value_t = 500, value_name = "MS")]
        interval_ms: u64,
        /// Render once and exit instead of polling
        #[arg(long)]
        once: bool,
    },
    /// Analyze audio files (levels, dynamics, stereo width and long-term spectrum)
    Analyze {
        /// Audio files to analyze; with several files the first is used as reference
        #[arg(required = true, value_name = "AUDIO")]
        files: Vec<PathBuf>,
        /// Print machine-readable JSON instead of human-readable output
        #[arg(long)]
        json: bool,
    },
    /// Locate an excerpt render inside a longer reference recording via chroma correlation
    Align {
        /// Full reference recording
        reference: PathBuf,
        /// Excerpt render to locate
        excerpt: PathBuf,
        /// Only use the first SECONDS of the excerpt (for example the score span without tail)
        #[arg(long, value_name = "SECONDS")]
        excerpt_seconds: Option<f64>,
        /// Excerpt tempo in BPM, used to report the reference performance tempo
        #[arg(long, value_name = "BPM")]
        excerpt_bpm: Option<f64>,
        /// Print machine-readable JSON instead of human-readable output
        #[arg(long)]
        json: bool,
    },
}

struct BuildResult {
    target: PathBuf,
}

pub fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::New { path } => command_new(&path),
        Commands::Check { path } => command_check(&path),
        Commands::Build {
            path,
            out,
            from,
            duration,
        } => command_build(&path, out.as_deref(), from, duration).map(|_| ()),
        Commands::Play {
            path,
            from,
            duration,
        } => command_play(&path, from, duration),
        Commands::Watch {
            path,
            from,
            duration,
            interval_ms,
            once,
        } => command_watch(&path, from, duration, interval_ms, once),
        Commands::Analyze { files, json } => command_analyze(&files, json),
        Commands::Align {
            reference,
            excerpt,
            excerpt_seconds,
            excerpt_bpm,
            json,
        } => command_align(&reference, &excerpt, excerpt_seconds, excerpt_bpm, json),
    }
}

fn command_new(path: &Path) -> Result<()> {
    let root = project::new_project(path)?;
    let name = root
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("music");
    println!("Created music package `{name}` at {}", root.display());
    println!("  next: mujic check / mujic build");
    Ok(())
}

fn command_check(path: &Path) -> Result<()> {
    let started = Instant::now();
    let (root, manifest) = project::resolve_project(path)?;
    println!(
        "   Checking {} v{} ({})",
        manifest.name,
        manifest.version,
        root.display()
    );
    let session = project::evaluate_project(&root, &manifest)?;
    let inspection = render::inspect(&session, &root, DEFAULT_SAMPLE_RATE)?;
    println!(
        "    Finished checking `{}` in {:.2}s",
        manifest.name,
        started.elapsed().as_secs_f64()
    );
    print_inspection(&inspection);
    Ok(())
}

fn range_from_args(from: Option<f64>, duration: Option<f64>) -> Option<RenderRange> {
    if from.is_none() && duration.is_none() {
        None
    } else {
        Some(RenderRange {
            start_seconds: from.unwrap_or(0.0),
            duration_seconds: duration,
        })
    }
}

fn preview_output(root: &Path, package_name: &str) -> PathBuf {
    root.join("target")
        .join(format!("{package_name}.preview.wav"))
}

fn print_range_summary(root: &Path, target: &Path, report: &RenderReport) {
    println!(
        "       WAV   {} ({:.2}s, {} Hz, 16-bit stereo, peak {:.2} dBFS)",
        show_path(root, target),
        report.seconds,
        report.sample_rate,
        report.peak_dbfs()
    );
    if report.normalized {
        println!(
            "       Mix   normalized from {:.2} dBFS to avoid clipping",
            report.peak_before_normalize_dbfs()
        );
    }
}

fn command_build(
    path: &Path,
    out: Option<&Path>,
    from: Option<f64>,
    duration: Option<f64>,
) -> Result<BuildResult> {
    let started = Instant::now();
    let (root, manifest) = project::resolve_project(path)?;
    let range = range_from_args(from, duration);
    if range.is_some() {
        println!(
            "   Preview {} v{} ({})",
            manifest.name,
            manifest.version,
            root.display()
        );
    } else {
        println!(
            "   Building {} v{} ({})",
            manifest.name,
            manifest.version,
            root.display()
        );
    }
    let session = project::evaluate_project(&root, &manifest)?;
    // Validate (including SoundFont/WAV assets) before creating directories or output files.
    let inspection = render::inspect(&session, &root, DEFAULT_SAMPLE_RATE)?;

    let target = project::resolve_output(out, &root, &manifest.name)?;
    let report = match range {
        Some(range) => render::render_range_to_wav(&session, &root, &target, range)?,
        None => render::render_to_wav(&session, &root, &target)?,
    };

    println!(
        "    Finished rendering `{}` in {:.2}s",
        manifest.name,
        started.elapsed().as_secs_f64()
    );
    print_range_summary(&root, &target, &report);
    for warning in &inspection.warnings {
        println!("    Warning {warning}");
    }
    Ok(BuildResult { target })
}

fn command_play(path: &Path, from: Option<f64>, duration: Option<f64>) -> Result<()> {
    let range = range_from_args(from, duration);
    let Some(range) = range else {
        let result = command_build(path, None, None, None)?;
        println!("     Playing {}", result.target.display());
        return open_in_system_player(&result.target);
    };

    let started = Instant::now();
    let (root, manifest) = project::resolve_project(path)?;
    println!(
        "   Previewing {} v{} from {:.2}s ({})",
        manifest.name,
        manifest.version,
        range.start_seconds,
        root.display()
    );
    let session = project::evaluate_project(&root, &manifest)?;
    let inspection = render::inspect(&session, &root, DEFAULT_SAMPLE_RATE)?;
    let target = preview_output(&root, &manifest.name);
    let report = render::render_range_to_wav(&session, &root, &target, range)?;
    println!(
        "    Finished rendering preview in {:.2}s",
        started.elapsed().as_secs_f64()
    );
    print_range_summary(&root, &target, &report);
    for warning in &inspection.warnings {
        println!("    Warning {warning}");
    }
    println!("     Playing {}", target.display());
    open_in_system_player(&target)
}

fn render_watch_once(
    path: &Path,
    range: Option<RenderRange>,
) -> Result<(PathBuf, String, PathBuf, RenderReport, Inspection, f64)> {
    let started = Instant::now();
    let (root, manifest) = project::resolve_project(path)?;
    let session = project::evaluate_project(&root, &manifest)?;
    let inspection = render::inspect(&session, &root, DEFAULT_SAMPLE_RATE)?;
    let target = if range.is_some() {
        preview_output(&root, &manifest.name)
    } else {
        project::resolve_output(None, &root, &manifest.name)?
    };
    let report = match range {
        Some(range) => render::render_range_to_wav(&session, &root, &target, range)?,
        None => render::render_to_wav(&session, &root, &target)?,
    };
    Ok((
        root,
        manifest.name,
        target,
        report,
        inspection,
        started.elapsed().as_secs_f64(),
    ))
}

fn command_watch(
    path: &Path,
    from: Option<f64>,
    duration: Option<f64>,
    interval_ms: u64,
    once: bool,
) -> Result<()> {
    ensure!(
        interval_ms >= 50,
        "watch interval must be at least 50 milliseconds, got {interval_ms}"
    );
    let range = range_from_args(from, duration);
    let (initial_root, _) = project::resolve_project(path)?;
    println!(
        "   Watching {} (polling every {} ms{})",
        initial_root.display(),
        interval_ms,
        if once { ", once" } else { "" }
    );
    let mut snapshot = watch::snapshot_project(&initial_root)?;
    loop {
        match render_watch_once(path, range) {
            Ok((root, package, target, report, inspection, elapsed)) => {
                println!(
                    "    Rendered `{}` -> {} ({:.2}s, peak {:.2} dBFS) in {:.2}s",
                    package,
                    show_path(&root, &target),
                    report.seconds,
                    report.peak_dbfs(),
                    elapsed
                );
                if report.normalized {
                    println!(
                        "       Mix   normalized from {:.2} dBFS to avoid clipping",
                        report.peak_before_normalize_dbfs()
                    );
                }
                for warning in &inspection.warnings {
                    println!("    Warning {warning}");
                }
            }
            Err(error) => {
                if once {
                    return Err(error);
                }
                println!("    Watch error: {error:#}");
            }
        }
        if once {
            return Ok(());
        }
        loop {
            std::thread::sleep(Duration::from_millis(interval_ms));
            let current = watch::snapshot_project(&initial_root)?;
            if current != snapshot {
                let changed = watch::changed_files(&snapshot, &current);
                snapshot = current;
                if !changed.is_empty() {
                    println!("    Changed {}", changed.join(", "));
                }
                break;
            }
        }
    }
}

fn command_analyze(files: &[PathBuf], json: bool) -> Result<()> {
    let analyses = files
        .iter()
        .map(|file| {
            analyze::analyze_file(file)
                .with_context(|| format!("failed to analyze {}", file.display()))
        })
        .collect::<Result<Vec<_>>>()?;

    if json {
        let items = analyses
            .iter()
            .map(AudioAnalysis::to_json)
            .collect::<Vec<_>>()
            .join(",\n");
        println!("[\n{items}\n]");
        return Ok(());
    }

    for analysis in &analyses {
        print_analysis(analysis);
    }
    if analyses.len() > 1 {
        let reference = &analyses[0];
        for candidate in &analyses[1..] {
            print_comparison(reference, candidate);
        }
    }
    Ok(())
}

fn command_align(
    reference_path: &Path,
    excerpt_path: &Path,
    excerpt_seconds: Option<f64>,
    excerpt_bpm: Option<f64>,
    json: bool,
) -> Result<()> {
    let reference = audio::load_audio_native(reference_path)
        .with_context(|| format!("failed to decode {}", reference_path.display()))?;
    let excerpt = audio::load_audio_native(excerpt_path)
        .with_context(|| format!("failed to decode {}", excerpt_path.display()))?;
    let alignment = align::align_audio(&reference, &excerpt, excerpt_seconds)
        .with_context(|| format!("failed to align {}", excerpt_path.display()))?;

    let excerpt_frames = ((alignment.excerpt_seconds * excerpt.sample_rate as f64).round()
        as usize)
        .min(excerpt.left.len());
    let reference_start = ((alignment.offset_seconds * reference.sample_rate as f64).round()
        as usize)
        .min(reference.left.len());
    let reference_frames =
        (alignment.matched_reference_seconds * reference.sample_rate as f64).round() as usize;
    let reference_end = (reference_start + reference_frames).min(reference.left.len());
    if reference_end <= reference_start {
        bail!("aligned reference segment is empty");
    }
    let reference_analysis = analyze::analyze_samples(
        Some(reference_path.to_path_buf()),
        reference.sample_rate,
        reference.source_channels,
        reference.source_bits,
        &reference.left[reference_start..reference_end],
        &reference.right[reference_start..reference_end],
    );
    let candidate_analysis = analyze::analyze_samples(
        Some(excerpt_path.to_path_buf()),
        excerpt.sample_rate,
        excerpt.source_channels,
        excerpt.source_bits,
        &excerpt.left[..excerpt_frames],
        &excerpt.right[..excerpt_frames],
    );
    let reference_bpm = excerpt_bpm.map(|bpm| bpm / alignment.scale);

    if json {
        fn number(value: f64) -> String {
            if value.is_finite() {
                format!("{value:.6}")
            } else {
                "null".to_string()
            }
        }
        let bpm_json = excerpt_bpm
            .map(number)
            .unwrap_or_else(|| "null".to_string());
        let reference_bpm_json = reference_bpm
            .map(number)
            .unwrap_or_else(|| "null".to_string());
        println!(
            concat!(
                "{{",
                "\"offset_seconds\":{},",
                "\"scale\":{},",
                "\"score\":{},",
                "\"excerpt_seconds\":{},",
                "\"matched_reference_seconds\":{},",
                "\"reference_duration_seconds\":{},",
                "\"excerpt_bpm\":{},",
                "\"reference_effective_bpm\":{},",
                "\"reference\":{},",
                "\"candidate\":{}",
                "}}"
            ),
            number(alignment.offset_seconds),
            number(alignment.scale),
            number(alignment.score as f64),
            number(alignment.excerpt_seconds),
            number(alignment.matched_reference_seconds),
            number(alignment.reference_duration_seconds),
            bpm_json,
            reference_bpm_json,
            reference_analysis.to_json(),
            candidate_analysis.to_json()
        );
        return Ok(());
    }

    println!("Aligned excerpt in reference");
    println!(
        "  reference  {} ({:.2} s)",
        reference_path.display(),
        alignment.reference_duration_seconds
    );
    println!(
        "  excerpt    {} ({:.2} s total; matched span {:.2} s)",
        excerpt_path.display(),
        excerpt.left.len() as f64 / excerpt.sample_rate as f64,
        alignment.excerpt_seconds
    );
    println!(
        "  offset     {:.2} s into reference (for {:.2} s)",
        alignment.offset_seconds, alignment.matched_reference_seconds
    );
    println!(
        "  scale      {:.3} reference seconds per excerpt second (reference plays at {:.1}% speed)",
        alignment.scale,
        100.0 / alignment.scale
    );
    if let Some(bpm) = excerpt_bpm {
        if let Some(effective) = reference_bpm {
            println!(
                "  tempo      {:.1} BPM in the reference (excerpt {:.1} BPM / {:.3})",
                effective, bpm, alignment.scale
            );
        }
    }
    println!(
        "  score      {:.3} mean chroma cosine similarity (1.0 = identical harmony)",
        alignment.score
    );
    println!();
    print_analysis(&reference_analysis);
    print_analysis(&candidate_analysis);
    print_comparison(&reference_analysis, &candidate_analysis);
    Ok(())
}

fn fmt_db(value: f64) -> String {
    if value.is_finite() {
        format!("{value:.2}")
    } else if value.is_nan() {
        "n/a".to_string()
    } else {
        "-inf".to_string()
    }
}

fn fmt_opt_db(value: Option<f64>) -> String {
    match value {
        Some(value) => fmt_db(value),
        None => "n/a".to_string(),
    }
}

fn print_analysis(analysis: &AudioAnalysis) {
    let label = analysis
        .path
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "<samples>".to_string());
    println!("Analyzing {label}");
    println!(
        "  format    {} ch, {} Hz, {}-bit, {:.2} s ({} frames)",
        analysis.source_channels,
        analysis.sample_rate,
        analysis.source_bits,
        analysis.duration_seconds,
        analysis.frames
    );
    println!(
        "  level     peak {} dBFS | RMS {} dBFS | crest {:.2} dB | dyn-range {:.2} dB",
        fmt_db(analysis.peak_dbfs),
        fmt_db(analysis.rms_dbfs),
        analysis.crest_db,
        analysis.dynamic_range_db
    );
    println!(
        "  stereo    correlation {} | side/mid {} dB | L/R balance {} dB",
        analysis
            .stereo_correlation
            .map(|value| format!("{value:+.3}"))
            .unwrap_or_else(|| "n/a".to_string()),
        fmt_opt_db(analysis.side_mid_db),
        fmt_opt_db(analysis.left_right_balance_db)
    );
    println!(
        "  spectrum  centroid {:.0} Hz | rolloff85 {:.0} Hz | rolloff95 {:.0} Hz | flatness {:.3}",
        analysis.spectral_centroid_hz,
        analysis.rolloff_85_hz,
        analysis.rolloff_95_hz,
        analysis.spectral_flatness
    );
    for chunk in analysis.bands.chunks(5) {
        let row = chunk
            .iter()
            .map(|band| format!("{:<7} {} dB", band.name, fmt_db(band.db)))
            .collect::<Vec<_>>()
            .join(" | ");
        println!("  bands     {row}");
    }
}

fn print_comparison(reference: &AudioAnalysis, candidate: &AudioAnalysis) {
    let ref_label = reference
        .path
        .as_ref()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "reference".to_string());
    let cand_label = candidate
        .path
        .as_ref()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "candidate".to_string());
    println!();
    println!("Comparison: {cand_label} - {ref_label}");
    println!(
        "  {:<18} {:>11} {:>11} {:>11}",
        "metric", "reference", "candidate", "delta"
    );
    let row = |label: &str, reference_value: Option<f64>, candidate_value: Option<f64>| {
        let fmt = |value: Option<f64>| match value {
            Some(value) if value.is_finite() => format!("{value:>11.2}"),
            Some(value) if value.is_nan() => format!("{:>11}", "n/a"),
            Some(_) => format!("{:>11}", "-inf"),
            None => format!("{:>11}", "n/a"),
        };
        let delta = match (reference_value, candidate_value) {
            (Some(a), Some(b)) if a.is_finite() && b.is_finite() => {
                format!("{:>+11.2}", b - a)
            }
            _ => format!("{:>11}", "n/a"),
        };
        println!(
            "  {:<18} {} {} {}",
            label,
            fmt(reference_value),
            fmt(candidate_value),
            delta
        );
    };
    row(
        "peak dBFS",
        Some(reference.peak_dbfs),
        Some(candidate.peak_dbfs),
    );
    row(
        "RMS dBFS",
        Some(reference.rms_dbfs),
        Some(candidate.rms_dbfs),
    );
    row(
        "crest dB",
        Some(reference.crest_db),
        Some(candidate.crest_db),
    );
    row(
        "dyn range dB",
        Some(reference.dynamic_range_db),
        Some(candidate.dynamic_range_db),
    );
    row(
        "stereo corr",
        reference.stereo_correlation,
        candidate.stereo_correlation,
    );
    row("side/mid dB", reference.side_mid_db, candidate.side_mid_db);
    row(
        "L/R balance dB",
        reference.left_right_balance_db,
        candidate.left_right_balance_db,
    );
    row(
        "centroid Hz",
        Some(reference.spectral_centroid_hz),
        Some(candidate.spectral_centroid_hz),
    );
    row(
        "rolloff85 Hz",
        Some(reference.rolloff_85_hz),
        Some(candidate.rolloff_85_hz),
    );
    row(
        "rolloff95 Hz",
        Some(reference.rolloff_95_hz),
        Some(candidate.rolloff_95_hz),
    );
    row(
        "flatness",
        Some(reference.spectral_flatness),
        Some(candidate.spectral_flatness),
    );
    for (index, band) in candidate.bands.iter().enumerate() {
        let ref_db = reference.bands.get(index).map(|item| item.db);
        row(&format!("band {}", band.name), ref_db, Some(band.db));
    }
}

fn print_inspection(inspection: &Inspection) {
    println!(
        "      Session span {:.2}s at {:.2} BPM (MIDI {} beats = {:.2}s; audio {:.2}s); render estimate ~{:.2}s at {} Hz",
        inspection.span_seconds,
        inspection.tempo,
        inspection.midi_beats_text,
        inspection.midi_span_seconds,
        inspection.audio_span_seconds,
        inspection.render_seconds,
        inspection.sample_rate
    );
    if inspection.master_fx.is_empty() {
        println!("      Master  fx: (none)");
    } else {
        println!("      Master  fx: {}", inspection.master_fx.join(" -> "));
    }
    if inspection.automation_events > 0 {
        println!(
            "      Automation: {} parameter event(s)",
            inspection.automation_events
        );
    }
    println!("      Buses");
    if inspection.buses.is_empty() {
        println!("        (none; tracks route directly to master)");
    } else {
        for bus in &inspection.buses {
            print_bus(bus);
        }
    }
    println!("      Tracks");
    if inspection.tracks.is_empty() {
        println!("        (none)");
    } else {
        for track in &inspection.tracks {
            print_track(track);
        }
    }
    for warning in &inspection.warnings {
        println!("      Warning {warning}");
    }
}

fn print_bus(bus: &BusSummary) {
    println!(
        "        {:<10} -> {:<8} | gain {:.2}, pan {:+.2}",
        bus.name, bus.parent, bus.gain, bus.pan
    );
    if !bus.fx.is_empty() {
        println!("                   fx: {}", bus.fx.join(" -> "));
    }
}

fn print_track(track: &TrackSummary) {
    let mut counts = if track.kind == "midi" {
        format!(
            "{} clip(s), {} note(s), {} control event(s)",
            track.clips, track.notes, track.controls
        )
    } else {
        format!("{} clip(s), {} note(s)", track.clips, track.notes)
    };
    if track.kind == "midi" {
        let mut extras = Vec::new();
        if track.trimmed_notes > 0 {
            extras.push(format!("{} trimmed at clip end", track.trimmed_notes));
        }
        if track.dropped_notes > 0 {
            extras.push(format!("{} beyond clip end dropped", track.dropped_notes));
        }
        if track.dropped_controls > 0 {
            extras.push(format!(
                "{} control(s) beyond clip end dropped",
                track.dropped_controls
            ));
        }
        if !extras.is_empty() {
            counts.push_str(&format!(" ({})", extras.join(", ")));
        }
    }
    println!(
        "        {:<10} [{}] {} -> {} | gain {:.2}, pan {:+.2}",
        track.name, track.kind, counts, track.bus, track.gain, track.pan
    );
    println!("                   source: {}", track.source);
    if !track.fx.is_empty() {
        println!("                   fx: {}", track.fx.join(" -> "));
    }
}

/// Show `target/...` relative to the project root when the file lives inside it.
fn show_path(root: &Path, target: &Path) -> String {
    match target.strip_prefix(root) {
        Ok(relative) => relative.display().to_string(),
        Err(_) => target.display().to_string(),
    }
}

/// Hand the WAV to the operating system's default player. The prototype stays offline:
/// it never streams audio itself.
fn open_in_system_player(path: &Path) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        let status = Command::new("cmd")
            .arg("/C")
            .arg("start")
            .arg("")
            .arg(path)
            .status()
            .context("failed to launch the system audio player with `cmd /C start`")?;
        if !status.success() {
            bail!("system audio player launcher exited with {status}");
        }
    }

    #[cfg(target_os = "macos")]
    {
        let status = Command::new("open")
            .arg(path)
            .status()
            .context("failed to launch the system audio player with `open`")?;
        if !status.success() {
            bail!("system audio player launcher exited with {status}");
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let status = Command::new("xdg-open")
            .arg(path)
            .status()
            .context("failed to launch the system audio player with `xdg-open`")?;
        if !status.success() {
            bail!("system audio player launcher exited with {status}");
        }
    }

    Ok(())
}
