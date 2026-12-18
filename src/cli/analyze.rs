use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use super::report::{print_analysis, print_comparison};
use crate::align;
use crate::analyze::{self, AudioAnalysis};
use crate::audio;

pub(super) fn command_analyze(files: &[PathBuf], json: bool) -> Result<()> {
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

pub(super) fn command_align(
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
