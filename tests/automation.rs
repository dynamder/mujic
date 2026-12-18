//! Parameter automation checks through the Scheme API and engine render paths.

mod common;

use std::fs;

use common::*;
use mujic::music::*;
use mujic::{render, scheme};

#[test]
fn scheme_parameter_events_automate_track_and_bus_strips() {
    let wav = write_test_wav("automation", 16_000, 1.0, 220.0);
    let wav_path = wav.to_string_lossy().replace('\\', "/");
    let energy = |samples: &[f32]| samples.iter().map(|sample| sample * sample).sum::<f32>();

    // Track pan ramp from hard left to hard right over one beat at 60 BPM (= 1 second).
    let pan_source = format!(
        r#"
(define loop-clip (audio-clip 0.0 1.0 "{wav_path}" 0.0 1.0))
(define loop-track (audio-track 'loop (list loop-clip) 'master (list) 1.0 0.0))
(define automation
  (list (param-ramp 0 1 (list 'track "loop" 'pan) -1.0 1.0)
        (param-event 0 (list 'track "loop" 'gain) 1.0)))
(define (main)
  (session 60 (list) (list) (list loop-track) automation))
"#
    );
    let session = scheme::evaluate_source(&pan_source).unwrap();
    assert_eq!(session.automation.len(), 2);
    assert_eq!(
        session.automation[0].target,
        ParamTarget::TrackPan("loop".to_string())
    );
    assert_eq!(
        session.automation[1].target,
        ParamTarget::TrackGain("loop".to_string())
    );
    let (left, right, _) = render::render_samples(&session, repo_root(), 16_000).unwrap();
    assert!(energy(&left[..1600]) > energy(&right[..1600]) * 4.0);
    assert!(energy(&right[14_400..16_000]) > energy(&left[14_400..16_000]) * 4.0);

    // Bus gain ramp then a step muting the track at 0.5 s.
    let gain_source = format!(
        r#"
(define loop-clip (audio-clip 0.0 1.0 "{wav_path}" 0.0 1.0))
(define loop-track (audio-track 'loop (list loop-clip) 'music (list) 1.0 0.0))
(define music-bus (bus 'music 'master (list) 1.0 0.0))
(define automation
  (list (param-ramp 0 1/2 (list 'bus "music" 'gain) 1.0 0.5)
        (param-event 1/2 (list 'track "loop" 'gain) 0.0)))
(define (main)
  (session 60 (list) (list music-bus) (list loop-track) automation))
"#
    );
    let session = scheme::evaluate_source(&gain_source).unwrap();
    assert_eq!(
        session.automation[0].target,
        ParamTarget::BusGain("music".to_string())
    );
    assert!(matches!(
        session.automation[1].kind,
        ParamEventKind::Step { .. }
    ));
    let (left, right, _) = render::render_samples(&session, repo_root(), 16_000).unwrap();
    assert!(energy(&left[..1600]) > 0.001);
    assert!(energy(&right[..1600]) > 0.001);
    assert!(
        energy(&left[8000..16_000]) < 1e-8 && energy(&right[8000..16_000]) < 1e-8,
        "step automation did not mute the track after 0.5 s"
    );

    // Unknown targets and overlapping events are caught during validation.
    let unknown_target = r#"
(define loop-track (audio-track 'loop (list) 'master (list) 1.0 0.0))
(define (main)
  (session 120 (list) (list) (list loop-track)
           (list (param-event 0 (list 'track "missing" 'gain) 1.0))))
"#;
    let session = scheme::evaluate_source(unknown_target).unwrap();
    let error = render::inspect(&session, repo_root(), 16_000)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("unknown track `missing`"),
        "unexpected error: {error}"
    );

    let overlap = r#"
(define loop-track (audio-track 'loop (list) 'master (list) 1.0 0.0))
(define (main)
  (session 120 (list) (list) (list loop-track)
           (list (param-event 1 (list 'track "loop" 'gain) 0.5)
                 (param-event 1 (list 'track "loop" 'gain) 1.0))))
"#;
    let session = scheme::evaluate_source(overlap).unwrap();
    let error = render::inspect(&session, repo_root(), 16_000)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("overlapping or duplicate events"),
        "unexpected error: {error}"
    );

    let bad_ramp = r#"
(define events (list (param-ramp 2 2 (list 'track "loop" 'gain) 1.0 0.0)))
(define (main) (session 120 (list) (list) (list) events))
"#;
    let error = scheme::evaluate_source(bad_ramp).unwrap_err().to_string();
    assert!(
        error.contains("ramp end") && error.contains("greater than start"),
        "unexpected error: {error}"
    );

    let bad_value = r#"
(define events (list (param-event 0 (list 'track "loop" 'pan) 2.0)))
(define (main) (session 120 (list) (list) (list) events))
"#;
    let error = scheme::evaluate_source(bad_value).unwrap_err().to_string();
    assert!(
        error.contains("outside -1..=1"),
        "unexpected error: {error}"
    );

    let _ = fs::remove_file(&wav);
}

#[test]
fn scheme_effect_parameter_automation_sweeps_filters_and_gains() {
    let wav = write_test_wav("fx-automation", 16_000, 1.0, 3_000.0);
    let wav_path = wav.to_string_lossy().replace('\\', "/");
    let energy = |samples: &[f32]| samples.iter().map(|sample| sample * sample).sum::<f32>();

    // Lowpass cutoff sweep from 100 Hz to 6 kHz over one beat at 60 BPM (= 1 second).
    let sweep_source = format!(
        r#"
(define loop-clip (audio-clip 0.0 1.0 "{wav_path}" 0.0 1.0))
(define loop-track
  (audio-track 'loop (list loop-clip) 'master
               (fx-chain (audio-lowpass 100.0 0.7))
               1.0 0.0))
(define automation
  (list (param-ramp 0 1 (list 'track "loop" 'fx 0 'cutoff) 100.0 6000.0)))
(define (main)
  (session 60 (list) (list) (list loop-track) automation))
"#
    );
    let session = scheme::evaluate_source(&sweep_source).unwrap();
    assert_eq!(
        session.automation[0].target,
        ParamTarget::TrackFx {
            name: "loop".to_string(),
            index: 0,
            param: "cutoff".to_string(),
        }
    );
    let (left, right, _) = render::render_samples(&session, repo_root(), 16_000).unwrap();
    let early = energy(&left[..1600]) + energy(&right[..1600]);
    let late = energy(&left[14_400..16_000]) + energy(&right[14_400..16_000]);
    assert!(
        late > early * 5.0,
        "filter sweep did not open: early energy {early}, late energy {late}"
    );
    assert!(left
        .iter()
        .chain(right.iter())
        .all(|sample| sample.is_finite()));

    // Bus effect gain step + master effect gain ramp.
    let gain_source = format!(
        r#"
(define loop-clip (audio-clip 0.0 1.0 "{wav_path}" 0.0 1.0))
(define loop-track (audio-track 'loop (list loop-clip) 'music (list) 1.0 0.0))
(define music-bus
  (bus 'music 'master (fx-chain (audio-gain 0.0)) 1.0 0.0))
(define automation
  (list (param-event 1/2 (list 'bus "music" 'fx 0 'gain-db) -48.0)
        (param-ramp 0 1 (list 'master 'fx 0 'gain-db) 0.0 -12.0)))
(define (main)
  (session 60 (fx-chain (audio-gain 0.0)) (list music-bus) (list loop-track) automation))
"#
    );
    let session = scheme::evaluate_source(&gain_source).unwrap();
    assert_eq!(
        session.automation[0].target,
        ParamTarget::BusFx {
            name: "music".to_string(),
            index: 0,
            param: "gain-db".to_string(),
        }
    );
    assert_eq!(
        session.automation[1].target,
        ParamTarget::MasterFx {
            index: 0,
            param: "gain-db".to_string(),
        }
    );
    let (left, right, _) = render::render_samples(&session, repo_root(), 16_000).unwrap();
    let early = energy(&left[..1600]) + energy(&right[..1600]);
    let late = energy(&left[8000..9600]) + energy(&right[8000..9600]);
    assert!(
        early > late * 1000.0,
        "bus effect gain step did not attenuate the signal after 0.5 s: early {early}, late {late}"
    );

    // Effect validation failures report clear, specific errors.
    let bad_param = format!(
        r#"
(define loop-clip (audio-clip 0.0 1.0 "{wav_path}" 0.0 1.0))
(define loop-track
  (audio-track 'loop (list loop-clip) 'master
               (fx-chain (audio-lowpass 100.0 0.7)) 1.0 0.0))
(define (main)
  (session 60 (list) (list) (list loop-track)
           (list (param-event 0 (list 'track "loop" 'fx 0 'madeup) 1.0))))
"#
    );
    let session = scheme::evaluate_source(&bad_param).unwrap();
    let error = render::inspect(&session, repo_root(), 16_000)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("unknown parameter `madeup`") && error.contains("available: cutoff, q"),
        "unexpected error: {error}"
    );

    let bad_value = format!(
        r#"
(define loop-clip (audio-clip 0.0 1.0 "{wav_path}" 0.0 1.0))
(define loop-track
  (audio-track 'loop (list loop-clip) 'master
               (fx-chain (audio-reverb 10.0 1.0 0.5 0.2)) 1.0 0.0))
(define (main)
  (session 60 (list) (list) (list loop-track)
           (list (param-event 0 (list 'track "loop" 'fx 0 'room-size) 99.0))))
"#
    );
    let session = scheme::evaluate_source(&bad_value).unwrap();
    let error = render::inspect(&session, repo_root(), 16_000)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("outside 5..=50") || error.contains("must be in 5..=50"),
        "unexpected error: {error}"
    );

    let bad_index = format!(
        r#"
(define loop-clip (audio-clip 0.0 1.0 "{wav_path}" 0.0 1.0))
(define loop-track (audio-track 'loop (list loop-clip) 'master (list) 1.0 0.0))
(define (main)
  (session 60 (list) (list) (list loop-track)
           (list (param-event 0 (list 'track "loop" 'fx 3 'cutoff) 1000.0))))
"#
    );
    let session = scheme::evaluate_source(&bad_index).unwrap();
    let error = render::inspect(&session, repo_root(), 16_000)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("no effect at index 3"),
        "unexpected error: {error}"
    );

    let _ = fs::remove_file(&wav);
}

#[test]
fn scheme_effect_automation_covers_reverb_chorus_and_limiter() {
    let wav = write_test_wav("full-fx-automation", 16_000, 1.0, 440.0);
    let wav_path = wav.to_string_lossy().replace('\\', "/");
    let make_source = |automation: &str| {
        format!(
            r#"
(define loop-clip (audio-clip 0.0 1.0 "{wav_path}" 0.0 1.0))
(define loop-track
  (audio-track 'loop (list loop-clip) 'master
               (fx-chain (audio-reverb 10.0 1.0 0.4 0.25)
                         (audio-chorus 0.4 0.004 0.2)
                         (audio-limiter 0.01 0.1))
               1.0 0.0))
(define automation
  (list {automation}))
(define (main)
  (session 60 (list) (list) (list loop-track) automation))
"#
        )
    };
    let static_source = make_source("(param-event 0 (list 'track \"loop\" 'fx 0 'mix) 0.0)");
    let static_session = scheme::evaluate_source(&static_source).unwrap();
    let (static_left, static_right, _) =
        render::render_samples(&static_session, repo_root(), 16_000).unwrap();

    let automated_source = make_source(
        r#"(param-ramp 0 1 (list 'track "loop" 'fx 0 'mix) 0.0 0.6)
           (param-event 0 (list 'track "loop" 'fx 0 'decay) 2.0)
           (param-ramp 0 1 (list 'track "loop" 'fx 0 'room-size) 8.0 20.0)
           (param-ramp 0 1 (list 'track "loop" 'fx 0 'damping) 0.1 0.8)
           (param-ramp 0 1 (list 'track "loop" 'fx 1 'rate) 0.2 1.2)
           (param-ramp 0 1 (list 'track "loop" 'fx 1 'depth) 0.002 0.01)
           (param-ramp 0 1 (list 'track "loop" 'fx 1 'mix) 0.0 0.5)
           (param-event 0 (list 'track "loop" 'fx 2 'attack) 0.01)
           (param-ramp 0 1 (list 'track "loop" 'fx 2 'release) 0.1 0.5)"#,
    );
    let session = scheme::evaluate_source(&automated_source).unwrap();
    assert_eq!(session.automation.len(), 9);
    let inspection = render::inspect(&session, repo_root(), 16_000).unwrap();
    assert_eq!(inspection.automation_events, 9);
    let (left, right, report) = render::render_samples(&session, repo_root(), 16_000).unwrap();
    assert_eq!(left.len(), right.len());
    assert!(
        left.iter()
            .chain(right.iter())
            .all(|sample| sample.is_finite() && sample.abs() <= 1.0001),
        "automated reverb/chorus/limiter produced invalid samples: {report:?}"
    );
    let automated_energy: f32 = left
        .iter()
        .chain(right.iter())
        .map(|sample| sample * sample)
        .sum();
    assert!(automated_energy > 0.01, "automated chain was silent");
    let difference: f32 = left
        .iter()
        .zip(static_left.iter())
        .map(|(a, b)| (a - b) * (a - b))
        .sum::<f32>()
        + right
            .iter()
            .zip(static_right.iter())
            .map(|(a, b)| (a - b) * (a - b))
            .sum::<f32>();
    assert!(
        difference > 0.01,
        "reverb/chorus/limiter automation did not alter the output: difference {difference}"
    );
    let _ = fs::remove_file(&wav);
}
