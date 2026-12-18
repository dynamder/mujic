//! CLI integration checks for build ranges and watch once previews.

mod common;

use std::fs;

use common::*;
use mujic::audio::DEFAULT_SAMPLE_RATE;

#[test]
fn cli_build_range_and_watch_once_write_previews() {
    let project_dir = temp_project(
        "diag",
        r#"(define (main)
  (session 60 (list) (list)
    (list (midi-track 'lead
                      (soundfont "assets/soundfonts/florestan-subset.sf2" 0 2 1.0)
                      (list (midi-clip 0 4 (phrase (bar (c4 4)))))
                      'master (list) 1.0 0.0))))
"#,
    );
    let out = project_dir.join("target/segment.wav");
    let binary = env!("CARGO_BIN_EXE_mujic");
    let build = std::process::Command::new(binary)
        .args([
            "build",
            project_dir.to_str().unwrap(),
            "--from",
            "0.25",
            "--duration",
            "0.5",
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .expect("run mujic build");
    assert!(
        build.status.success(),
        "build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(out.is_file());
    let mut reader = hound::WavReader::open(&out).unwrap();
    let spec = reader.spec();
    assert_eq!(spec.sample_rate, DEFAULT_SAMPLE_RATE);
    assert_eq!(spec.channels, 2);
    assert_eq!(
        reader.samples::<i16>().count(),
        (0.5 * DEFAULT_SAMPLE_RATE as f64) as usize * 2
    );

    let watch = std::process::Command::new(binary)
        .args([
            "watch",
            project_dir.to_str().unwrap(),
            "--from",
            "0.0",
            "--duration",
            "0.25",
            "--interval-ms",
            "50",
            "--once",
        ])
        .output()
        .expect("run mujic watch --once");
    assert!(
        watch.status.success(),
        "watch --once failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&watch.stdout),
        String::from_utf8_lossy(&watch.stderr)
    );
    let stdout = String::from_utf8_lossy(&watch.stdout);
    assert!(stdout.contains("Rendered `diag`"), "{stdout}");
    let preview = project_dir.join("target/diag.preview.wav");
    assert!(preview.is_file(), "missing preview {}", preview.display());
    let _ = fs::remove_dir_all(project_dir.parent().unwrap());
}
