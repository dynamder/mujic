use std::path::Path;
use std::process::Command;

use anyhow::{bail, Context, Result};

use crate::analyze::AudioAnalysis;
use crate::render::{BusSummary, Inspection, RenderReport, TrackSummary};

pub(super) fn print_range_summary(root: &Path, target: &Path, report: &RenderReport) {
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

pub(super) fn fmt_db(value: f64) -> String {
    if value.is_finite() {
        format!("{value:.2}")
    } else if value.is_nan() {
        "n/a".to_string()
    } else {
        "-inf".to_string()
    }
}

pub(super) fn fmt_opt_db(value: Option<f64>) -> String {
    match value {
        Some(value) => fmt_db(value),
        None => "n/a".to_string(),
    }
}

pub(super) fn print_analysis(analysis: &AudioAnalysis) {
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

pub(super) fn print_comparison(reference: &AudioAnalysis, candidate: &AudioAnalysis) {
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

pub(super) fn print_inspection(inspection: &Inspection) {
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
pub(super) fn show_path(root: &Path, target: &Path) -> String {
    match target.strip_prefix(root) {
        Ok(relative) => relative.display().to_string(),
        Err(_) => target.display().to_string(),
    }
}

pub(super) fn open_in_system_player(path: &Path) -> Result<()> {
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
