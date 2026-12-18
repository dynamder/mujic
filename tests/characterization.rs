//! Deterministic render snapshots used as a safety net for engine refactors.

use std::f32::consts::TAU;
use std::fs;
use std::path::Path;

use hound::{SampleFormat, WavSpec, WavWriter};
use mujic::render::{self, RenderRange};
use mujic::scheme;

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn write_fixture_wav(label: &str, sample_rate: u32, seconds: f64) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "mujic-characterization-{}-{label}.wav",
        std::process::id()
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
        let sample = ((t * 440.0 * TAU).sin() * 0.5 + (t * 660.0 * TAU).sin() * 0.25) * 0.8;
        writer
            .write_sample((sample * i16::MAX as f32) as i16)
            .unwrap();
    }
    writer.finalize().unwrap();
    path
}

struct Snapshot {
    frames: usize,
    peak: f32,
    normalized: bool,
    energy: f64,
    checksum: f64,
}

fn snapshot(left: &[f32], right: &[f32], report: &render::RenderReport) -> Snapshot {
    let energy = left
        .iter()
        .chain(right.iter())
        .map(|sample| (*sample as f64) * (*sample as f64))
        .sum();
    let checksum = left
        .iter()
        .enumerate()
        .map(|(index, sample)| *sample as f64 * ((index % 17) as f64 + 1.0))
        .sum::<f64>()
        + right
            .iter()
            .enumerate()
            .map(|(index, sample)| *sample as f64 * ((index % 13) as f64 + 1.0))
            .sum::<f64>();
    assert_eq!(left.len(), right.len());
    assert_eq!(left.len(), report.frames);
    Snapshot {
        frames: report.frames,
        peak: report.peak,
        normalized: report.normalized,
        energy,
        checksum,
    }
}

fn assert_close(actual: f64, expected: f64, tolerance: f64, label: &str) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{label}: expected {expected:.9}, got {actual:.9} (tolerance {tolerance})"
    );
}

fn fixture_session() -> (mujic::music::Session, std::path::PathBuf) {
    let wav = write_fixture_wav("mix", 16_000, 0.75);
    let wav_path = wav.to_string_lossy().replace('\\', "/");
    let source = format!(
        r#"
(define loop-clip (audio-clip 0.0 0.75 "{wav_path}" 0.0 0.75))
(define loop-fx
  (fx-chain
    (audio-delay 0.045 0.35 0.25)
    (audio-lowpass 2500.0 0.8)
    (audio-saturate 1.6 0.2)
    (audio-reverb 22.0 1.4 0.45 0.18)
    (audio-gain -2.5)))
(define loop-track
  (audio-track 'loop (list loop-clip) 'music loop-fx 0.9 0.1))
(define music-bus (bus 'music 'master (fx-chain (audio-highpass 30.0 0.7)) 0.95 0.0))
(define automation
  (list (param-ramp 0 2 (list 'track "loop" 'fx 1 'cutoff) 500.0 3500.0)
        (param-ramp 0 2 (list 'track "loop" 'gain) 0.7 1.0)))
(define (main)
  (session 120
           (fx-chain (audio-bell 1000.0 0.9 1.5))
           (list music-bus)
           (list loop-track)
           automation))
"#
    );
    (scheme::evaluate_source(&source).unwrap(), wav)
}

#[test]
fn render_mix_snapshot() {
    let (session, wav) = fixture_session();
    let (left, right, report) = render::render_samples(&session, repo_root(), 16_000).unwrap();
    let full = snapshot(&left, &right, &report);
    assert_eq!(full.frames, 44_217);
    assert!(!full.normalized);
    assert_close(full.peak as f64, 0.114_355_125, 1e-6, "full peak");
    assert_close(full.energy, 60.213_848_492, 1e-4, "full energy");
    assert_close(full.checksum, 0.256_611_922, 1e-5, "full checksum");

    let range = RenderRange {
        start_seconds: 0.25,
        duration_seconds: Some(0.4),
    };
    let (left, right, report) = render::render_range(&session, repo_root(), 16_000, range).unwrap();
    let partial = snapshot(&left, &right, &report);
    assert_eq!(partial.frames, 6_400);
    assert!(!partial.normalized);
    assert_close(partial.peak as f64, 0.110_599_592, 1e-6, "range peak");
    assert_close(partial.energy, 34.000_128_660, 1e-4, "range energy");
    assert_close(partial.checksum, -0.632_224_830, 1e-5, "range checksum");
    let _ = fs::remove_file(&wav);
}
