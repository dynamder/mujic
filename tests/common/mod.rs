#![allow(dead_code)]

use std::f32::consts::TAU;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use hound::{SampleFormat, WavSpec, WavWriter};
use mujic::music::*;
use mujic::{project, render, scheme};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

pub fn b(numerator: i64, denominator: i64) -> Beat {
    Beat::new(numerator, denominator)
}

pub fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

pub fn write_test_wav(label: &str, sample_rate: u32, seconds: f64, frequency: f32) -> PathBuf {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "mujic-daw-{}-{}-{}.wav",
        std::process::id(),
        label,
        id
    ));
    let spec = WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut writer = WavWriter::create(&path, spec).unwrap();
    let frames = (sample_rate as f64 * seconds) as usize;
    for index in 0..frames {
        let t = index as f32 / sample_rate as f32;
        let sample = (t * frequency * TAU).sin() * 0.5;
        writer
            .write_sample((sample * i16::MAX as f32) as i16)
            .unwrap();
    }
    writer.finalize().unwrap();
    path
}

pub fn simple_audio_track(clips: Vec<AudioClip>, bus: &str, fx: Vec<AudioEffect>) -> Track {
    Track {
        name: "loop".to_string(),
        kind: TrackKind::Audio { clips },
        bus: bus.to_string(),
        fx,
        gain: 1.0,
        pan: 0.0,
        source: None,
    }
}

pub fn temp_workspace(label: &str) -> PathBuf {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("mujic-daw-{}-{}-{}", std::process::id(), label, id));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn temp_project(label: &str, main_scm: &str) -> PathBuf {
    let workspace = temp_workspace(label);
    let project_dir = workspace.join("diag");
    project::new_project(&project_dir).unwrap();
    fs::write(project_dir.join("src/main.scm"), main_scm).unwrap();
    project_dir
}

pub fn energy(samples: &[f32]) -> f32 {
    samples.iter().map(|sample| sample * sample).sum()
}

pub fn render_single_soundfont_track(pattern_expr: &str) -> (Vec<f32>, Vec<f32>) {
    let source = format!(
        r#"
(define (main)
  (session 60 (list) (list)
    (list (midi-track 'piano
            (soundfont "templates/project/assets/soundfonts/florestan-subset.sf2" 0 2 1.0)
            (list (midi-clip 0 4 {pattern_expr}))
            'master (list) 1.0 0.0))))
"#
    );
    let session = scheme::evaluate_source(&source).unwrap();
    let (left, right, _) = render::render_samples(&session, repo_root(), 16_000).unwrap();
    (left, right)
}
