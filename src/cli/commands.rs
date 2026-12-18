use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{ensure, Result};

use crate::audio::DEFAULT_SAMPLE_RATE;
use crate::project;
use crate::render::{self, Inspection, RenderRange, RenderReport};
use crate::watch;

use super::report::{open_in_system_player, print_inspection, print_range_summary, show_path};

pub(super) struct BuildResult {
    pub(super) target: PathBuf,
}

pub(super) fn command_new(path: &Path) -> Result<()> {
    let root = project::new_project(path)?;
    let name = root
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("music");
    println!("Created music package `{name}` at {}", root.display());
    println!("  next: mujic check / mujic build");
    Ok(())
}

pub(super) fn command_check(path: &Path) -> Result<()> {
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

pub(super) fn command_build(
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

pub(super) fn command_play(path: &Path, from: Option<f64>, duration: Option<f64>) -> Result<()> {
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

pub(super) fn command_watch(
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
