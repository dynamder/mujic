//! Scheme front-end checks: notation, pattern data, control events and source diagnostics.

mod common;

use std::fs;

use common::*;
use mujic::audio::DEFAULT_SAMPLE_RATE;
use mujic::music::*;
use mujic::{project, render, scheme};

#[test]
fn scheme_api_builds_audio_track_and_session() {
    let wav = write_test_wav("scheme", DEFAULT_SAMPLE_RATE, 0.5, 220.0);
    let wav_path = wav.to_string_lossy().replace('\\', "/");
    let source = format!(
        r#"
(define loop-clip (audio-clip 0.0 0.5 "{wav_path}" 0.0 0.8))
(define loop-track
  (audio-track 'loop
               (list loop-clip)
               'master
               (fx-chain (audio-lowpass 3000.0 0.7))
               1.0
               0.0))
(define (main)
  (session 120 (list) (list) (list loop-track)))
"#
    );

    let session = scheme::evaluate_source(&source).unwrap();
    assert_eq!(session.tempo, 120.0);
    assert_eq!(session.tracks.len(), 1);
    assert_eq!(session.tracks[0].kind_name(), "audio");

    let inspection = render::inspect(&session, repo_root(), 16_000).unwrap();
    assert_eq!(inspection.tracks[0].kind, "audio");
    assert_eq!(inspection.tracks[0].clips, 1);
    assert_eq!(inspection.tracks[0].fx.len(), 1);

    let (left, _right, report) = render::render_samples(&session, repo_root(), 16_000).unwrap();
    assert!(report.peak > 0.01);
    assert!(left.iter().any(|sample| sample.abs() > 0.01));

    let _ = fs::remove_file(&wav);
}

#[test]
fn scheme_notes_are_lisp_voices_with_validated_bars_chords_and_rests() {
    let source = r#"
(define pattern
  (pipe
    (phrase
      (bar (e4 1/2) (a4 1/2) ((chord c4 e4 g4) 1) (silence 1/2) (b4 1/2) (e4 1/2) (c5 1/2))
      (bar (fs4 3/2 100) (bb2 1/2) (e4 2)))
    (velocity-ramp 60 100)))

(define (main)
  (session 120
           (list)
           (list)
           (list (midi-track 'lead
                             (soundfont "templates/project/assets/soundfonts/florestan-subset.sf2" 0 2 1.0)
                             (list (midi-clip 0 (bars 2) pattern))
                             'master
                             (list)
                             1.0
                             0.0))))
"#;
    let session = scheme::evaluate_source(source).unwrap();
    let inspection = render::inspect(&session, repo_root(), 16_000).unwrap();
    assert_eq!(inspection.midi_beats, b(8, 1));
    assert_eq!(inspection.midi_beats_text, "8");
    assert_eq!(inspection.tracks[0].notes, 11);
    assert_eq!(inspection.tracks[0].dropped_notes, 0);
    assert_eq!(inspection.tracks[0].trimmed_notes, 0);

    // 3/4 phrase: `phrase-in` changes the bar length used for validation.
    let three_four = r#"
(define pattern (phrase-in 3 (bar (c4 3)) (bar (e4 1) (g4 2))))
(define (main)
  (session 120 (list) (list)
           (list (midi-track 'lead
                             (soundfont "templates/project/assets/soundfonts/florestan-subset.sf2" 0 2 1.0)
                             (list (midi-clip 0 6 pattern))
                             'master (list) 1.0 0.0))))
"#;
    let session = scheme::evaluate_source(three_four).unwrap();
    let inspection = render::inspect(&session, repo_root(), 16_000).unwrap();
    assert_eq!(inspection.tracks[0].notes, 3);
    assert_eq!(inspection.midi_beats, b(6, 1));

    // A bar whose events do not add up to the expected length is rejected.
    let bad_bar = r#"
(define pattern (phrase (bar (c4 1) (d4 1)) (bar (e4 4))))
(define (main) (session 120 (list) (list) (list)))
"#;
    let error = scheme::evaluate_source(bad_bar).unwrap_err().to_string();
    assert!(
        error.contains("bar 1 has 2 beats, expected 4"),
        "unexpected error: {error}"
    );

    let bad_pitch = r#"
(define pattern (phrase (bar (notanote 4))))
(define (main) (session 120 (list) (list) (list)))
"#;
    let error = scheme::evaluate_source(bad_pitch).unwrap_err().to_string();
    assert!(
        error.to_lowercase().contains("notanote") || error.contains("invalid pitch"),
        "unexpected error: {error}"
    );
}

#[test]
fn scheme_pattern_events_are_plain_data_and_round_trip() {
    let source = r#"
(define base
  (phrase
    (bar (e4 1/2 60) (a4 1/2 70) (silence 1) (c5 2 80))))

(define adjusted
  (map (lambda (event)
         (list (car event)
               (cadr event)
               (caddr event)
               (+ 10 (cadddr event))))
       (pattern-events base)))

(define transformed
  (pattern-from-events
    (cons (note-event 0 1/4 'c4 60) adjusted)
    (pattern-span base)))

(define auto
  (pattern-from-events (pattern-events (e4 3))))

(define (main)
  (session 120 (list) (list)
    (list
      (midi-track 'lead
        (soundfont "templates/project/assets/soundfonts/florestan-subset.sf2" 0 2 1.0)
        (list (midi-clip 0 (bars 1) transformed)
              (midi-clip (bars 1) (bars 1) auto))
        'master (list) 1.0 0.0))))
"#;
    let session = scheme::evaluate_source(source).unwrap();
    let TrackKind::Midi { clips, .. } = &session.tracks[0].kind else {
        panic!("expected MIDI track");
    };
    assert_eq!(clips.len(), 2);
    let pattern = &clips[0].pattern;
    assert_eq!(pattern.span, b(4, 1));
    assert_eq!(pattern.events.len(), 4);
    assert_eq!(
        pattern.events[0],
        NoteEvent {
            start: b(0, 1),
            duration: b(1, 4),
            pitch: 60,
            velocity: 60,
        }
    );
    assert_eq!(
        pattern.events[1],
        NoteEvent {
            start: b(0, 1),
            duration: b(1, 2),
            pitch: 64,
            velocity: 70,
        }
    );
    assert_eq!(
        pattern.events[2],
        NoteEvent {
            start: b(1, 2),
            duration: b(1, 2),
            pitch: 69,
            velocity: 80,
        }
    );
    assert_eq!(
        pattern.events[3],
        NoteEvent {
            start: b(2, 1),
            duration: b(2, 1),
            pitch: 72,
            velocity: 90,
        }
    );
    let auto = &clips[1].pattern;
    assert_eq!(auto.span, b(3, 1));
    assert_eq!(auto.events.len(), 1);
    assert_eq!(auto.events[0].pitch, 64);
    assert_eq!(auto.events[0].duration, b(3, 1));

    let bad_span = r#"
(define bad (pattern-from-events (list (list 0 4 'c4 90)) 2))
(define (main) (session 120 (list) (list) (list)))
"#;
    let error = scheme::evaluate_source(bad_span).unwrap_err().to_string();
    assert!(
        error.contains("exceeds the pattern span"),
        "unexpected error: {error}"
    );

    let bad_shape = r#"
(define bad (pattern-from-events (list (list 0 4 'c4)) 4))
(define (main) (session 120 (list) (list) (list)))
"#;
    let error = scheme::evaluate_source(bad_shape).unwrap_err().to_string();
    assert!(
        error.contains("note event must be a list"),
        "unexpected error: {error}"
    );
}

#[test]
fn scheme_expression_events_roundtrip_transform_and_validate() {
    let source = r#"
(define base (phrase (bar (c4 2) (silence 2))))
(define shaped
  (pipe base
        (controls (channel-aftertouch 1 64)
                  (poly-aftertouch 1 'c4 90)
                  (note-expression 1 'c4 'brightness 0.6)
                  (sustain 0 #t))
        (transpose 12)
        (stretch 2)))
(define from-controls
  (pattern-from-controls
    (list (channel-aftertouch 0 20)
          (poly-aftertouch 1/2 'c4 30)
          (note-expression 1 'c4 'expression 0.25))
    2))
(define (main)
  (session 120 (list) (list)
    (list (midi-track 'lead
                      (soundfont "templates/project/assets/soundfonts/florestan-subset.sf2" 0 2 1.0)
                      (list (midi-clip 0 8 shaped)
                            (midi-clip 8 4 from-controls))
                      'master (list) 1.0 0.0))))
"#;
    let session = scheme::evaluate_source(source).unwrap();
    let TrackKind::Midi { clips, .. } = &session.tracks[0].kind else {
        panic!("expected MIDI track");
    };
    let shaped = &clips[0].pattern;
    assert_eq!(shaped.span, b(8, 1));
    let controls = &shaped.controls;
    assert_eq!(controls.len(), 4);
    assert_eq!(
        controls[0],
        ControlEvent {
            at: b(2, 1),
            kind: ControlEventKind::ChannelAftertouch { pressure: 64 },
        }
    );
    assert_eq!(
        controls[1],
        ControlEvent {
            at: b(2, 1),
            kind: ControlEventKind::PolyAftertouch {
                pitch: 72,
                pressure: 90,
            },
        }
    );
    assert_eq!(
        controls[2],
        ControlEvent {
            at: b(2, 1),
            kind: ControlEventKind::NoteExpression {
                pitch: 72,
                kind: 5,
                value: 0.6,
            },
        }
    );
    assert_eq!(
        controls[3],
        ControlEvent {
            at: b(0, 1),
            kind: ControlEventKind::ControlChange {
                controller: 64,
                value: 127,
            },
        }
    );
    let from_controls = &clips[1].pattern;
    assert_eq!(from_controls.controls.len(), 3);
    assert_eq!(
        from_controls.controls[1],
        ControlEvent {
            at: b(1, 2),
            kind: ControlEventKind::PolyAftertouch {
                pitch: 60,
                pressure: 30,
            },
        }
    );
    assert_eq!(
        from_controls.controls[2],
        ControlEvent {
            at: b(1, 1),
            kind: ControlEventKind::NoteExpression {
                pitch: 60,
                kind: 4,
                value: 0.25,
            },
        }
    );

    // Validation failures point at the constructor call.
    let evaluate = |body: &str| {
        scheme::evaluate_source(&format!(
            "{body}\n(define (main) (session 120 (list) (list) (list)))"
        ))
    };
    let error = evaluate(r#"(define bad (channel-aftertouch 0 128))"#)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("pressure") && error.contains("0..=127"),
        "unexpected error: {error}"
    );
    let error = evaluate(r#"(define bad (poly-aftertouch 0 'c4 128))"#)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("pressure") && error.contains("0..=127"),
        "unexpected error: {error}"
    );
    let error = evaluate(r#"(define bad (note-expression 0 'c4 'madeup 0.5))"#)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("unknown note-expression kind"),
        "unexpected error: {error}"
    );
    let error = evaluate(r#"(define bad (note-expression 0 'c4 'volume 1.5))"#)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("normalized 0..=1"),
        "unexpected error: {error}"
    );

    // Note expression is VST3-only; SoundFont tracks reject it at check time.
    let sf_note_expression = r#"
(define (main)
  (session 120 (list) (list)
    (list (midi-track 'lead
                      (soundfont "templates/project/assets/soundfonts/florestan-subset.sf2" 0 2 1.0)
                      (list (midi-clip 0 4 (pipe (c4 4) (controls (note-expression 0 'c4 'volume 0.5)))))
                      'master (list) 1.0 0.0))))
"#;
    let session = scheme::evaluate_source(sf_note_expression).unwrap();
    let error = render::inspect(&session, repo_root(), 16_000)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("note-expression") && error.contains("VST3 instrument tracks"),
        "unexpected error: {error}"
    );

    // Channel/poly aftertouch on a SoundFont track is kept in the data model, reported as a
    // backend warning, and does not break rendering.
    let sf_aftertouch = r#"
(define (main)
  (session 120 (list) (list)
    (list (midi-track 'lead
                      (soundfont "templates/project/assets/soundfonts/florestan-subset.sf2" 0 2 1.0)
                      (list (midi-clip 0 4 (pipe (c4 4)
                                                 (controls (channel-aftertouch 1 64)
                                                           (poly-aftertouch 1 'c4 90)))))
                      'master (list) 1.0 0.0))))
"#;
    let session = scheme::evaluate_source(sf_aftertouch).unwrap();
    let inspection = render::inspect(&session, repo_root(), 16_000).unwrap();
    assert_eq!(inspection.tracks[0].controls, 2);
    assert!(
        inspection
            .warnings
            .iter()
            .any(|warning| warning.contains("aftertouch") && warning.contains("ignored")),
        "{:?}",
        inspection.warnings
    );
    let (left, right, report) = render::render_samples(&session, repo_root(), 16_000).unwrap();
    assert!(report.peak > 0.001);
    assert!(left
        .iter()
        .chain(right.iter())
        .all(|sample| sample.is_finite()));
}

#[test]
fn scheme_renders_polyphonic_hands_with_sustained_and_sixteenth_notes() {
    // Mirrors a piano texture from the real score: a right hand with a sustained note and
    // repeated sixteenths, and a left hand with an eighth-note arpeggio, layered with `par`.
    let source = r#"
(define right-hand
  (phrase
    (bar (b4 3)
         (silence 1/2)
         (pipe (cs5 1/4 60) (repeat 2)))
    (bar (pipe (b4 1/4 60) (repeat 16) (velocity-ramp 55 100)))
    (bar (b4 4))))

(define left-hand
  (phrase
    (bar (c3 1/2) (e3 1/2) (g3 1/2) (e3 1/2) (c3 1/2) (e3 1/2) (g3 1/2) (e3 1/2))
    (bar (b2 1/2) (d3 1/2) (fs3 1/2) (d3 1/2) (b2 1/2) (d3 1/2) (fs3 1/2) (d3 1/2))
    (bar (fs2 1) (fs2 1 110) (fs2 1) (fs2 1 110))))

(define (main)
  (session 90
           (list)
           (list)
           (list (midi-track 'piano
                             (soundfont "templates/project/assets/soundfonts/florestan-subset.sf2" 0 2 1.0)
                             (list (midi-clip 0 (bars 3) (par right-hand left-hand)))
                             'master
                             (list)
                             1.0
                             0.0))))
"#;
    let session = scheme::evaluate_source(source).unwrap();
    let inspection = render::inspect(&session, repo_root(), 16_000).unwrap();
    assert_eq!(inspection.midi_beats, b(12, 1));
    assert_eq!(inspection.tracks[0].notes, 20 + 20);
    assert_eq!(inspection.tracks[0].dropped_notes, 0);
    assert!(inspection.warnings.is_empty(), "{:?}", inspection.warnings);

    let (left, right, report) = render::render_samples(&session, repo_root(), 16_000).unwrap();
    assert_eq!(left.len(), right.len());
    assert!(report.peak > 0.005, "piano texture was silent: {report:?}");
    assert!(report.seconds >= 8.0, "12 beats at 90 BPM: {report:?}");
    assert!(left
        .iter()
        .chain(right.iter())
        .all(|sample| sample.is_finite()));
}

#[test]
fn scheme_pattern_standard_library_transforms_and_controls_are_plain_data() {
    let source = r#"
(define base
  (phrase (bar (c4 1) (d4 1) (e4 2))))

(define pedaled
  (pipe base
        (controls (sustain 0 #t) (pitch-bend 1 0.5) (cc 2 11 100))
        (stretch 2)
        (repeat 2)))

(define echoed
  (pipe (c4 1/2 100) (echo 1/4 0.5 2)))

(define (main)
  (session 60 (list) (list)
    (list (midi-track 'lead
            (soundfont "templates/project/assets/soundfonts/florestan-subset.sf2" 0 2 1.0)
            (list (midi-clip 0 16 pedaled)
                  (midi-clip 16 4 (seq (e4 1) (g4 1)))
                  (midi-clip 20 4 (par (c4 1) (e4 2)))
                  (midi-clip 24 2 echoed)
                  (midi-clip 26 1 (pattern-from-events '((0 1/2 c4 90)) 1/2)))
            'master (list) 1.0 0.0))))
"#;
    let session = scheme::evaluate_source(source).unwrap();
    let TrackKind::Midi { clips, .. } = &session.tracks[0].kind else {
        panic!("expected MIDI track");
    };
    assert_eq!(clips.len(), 5);

    let pedaled = &clips[0].pattern;
    assert_eq!(pedaled.span, b(16, 1));
    assert_eq!(pedaled.events.len(), 6);
    assert_eq!(
        pedaled.events,
        vec![
            NoteEvent {
                start: b(0, 1),
                duration: b(2, 1),
                pitch: 60,
                velocity: 90,
            },
            NoteEvent {
                start: b(2, 1),
                duration: b(2, 1),
                pitch: 62,
                velocity: 90,
            },
            NoteEvent {
                start: b(4, 1),
                duration: b(4, 1),
                pitch: 64,
                velocity: 90,
            },
            NoteEvent {
                start: b(8, 1),
                duration: b(2, 1),
                pitch: 60,
                velocity: 90,
            },
            NoteEvent {
                start: b(10, 1),
                duration: b(2, 1),
                pitch: 62,
                velocity: 90,
            },
            NoteEvent {
                start: b(12, 1),
                duration: b(4, 1),
                pitch: 64,
                velocity: 90,
            },
        ]
    );
    assert_eq!(pedaled.controls.len(), 6);
    assert_eq!(
        pedaled.controls[0],
        ControlEvent {
            at: b(0, 1),
            kind: ControlEventKind::ControlChange {
                controller: 64,
                value: 127,
            },
        }
    );
    assert_eq!(
        pedaled.controls[1],
        ControlEvent {
            at: b(2, 1),
            kind: ControlEventKind::PitchBend { amount: 0.5 },
        }
    );
    assert_eq!(
        pedaled.controls[2],
        ControlEvent {
            at: b(4, 1),
            kind: ControlEventKind::ControlChange {
                controller: 11,
                value: 100,
            },
        }
    );
    assert_eq!(pedaled.controls[3].at, b(8, 1));
    assert_eq!(pedaled.controls[4].at, b(10, 1));
    assert_eq!(pedaled.controls[5].at, b(12, 1));

    let sequential = &clips[1].pattern;
    assert_eq!(sequential.span, b(2, 1));
    assert_eq!(sequential.events.len(), 2);
    assert_eq!(sequential.events[0].start, b(0, 1));
    assert_eq!(sequential.events[0].pitch, 64);
    assert_eq!(sequential.events[1].start, b(1, 1));
    assert_eq!(sequential.events[1].pitch, 67);

    let parallel = &clips[2].pattern;
    assert_eq!(parallel.span, b(2, 1));
    assert_eq!(parallel.events.len(), 2);
    assert_eq!(parallel.events[0].pitch, 60);
    assert_eq!(parallel.events[1].pitch, 64);

    let echoed = &clips[3].pattern;
    assert_eq!(echoed.span, b(1, 1));
    assert_eq!(echoed.events.len(), 3);
    assert_eq!(echoed.events[0].start, b(0, 1));
    assert_eq!(echoed.events[0].velocity, 100);
    assert_eq!(echoed.events[1].start, b(1, 4));
    assert_eq!(echoed.events[1].velocity, 50);
    assert_eq!(echoed.events[2].start, b(1, 2));
    assert_eq!(echoed.events[2].velocity, 25);

    // A quoted rational event list passes through macro source capture unchanged.
    let quoted = &clips[4].pattern;
    assert_eq!(quoted.span, b(1, 2));
    assert_eq!(quoted.events.len(), 1);
    assert_eq!(quoted.events[0].start, b(0, 1));
    assert_eq!(quoted.events[0].duration, b(1, 2));
    assert_eq!(quoted.events[0].pitch, 60);
    assert_eq!(quoted.events[0].velocity, 90);
}

#[test]
fn scheme_control_events_are_validated() {
    let evaluate = |body: &str| {
        scheme::evaluate_source(&format!(
            "{body}\n(define (main) (session 120 (list) (list) (list)))"
        ))
    };

    let error = evaluate(r#"(define c (cc 0 128 1))"#)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("controller") && error.contains("0..=127"),
        "unexpected error: {error}"
    );

    let error = evaluate(r#"(define c (cc 0 64 -1))"#)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("value") && error.contains("0..=127"),
        "unexpected error: {error}"
    );

    let error = evaluate(r#"(define b (pitch-bend 0 1.5))"#)
        .unwrap_err()
        .to_string();
    assert!(error.contains("-1.0..=1.0"), "unexpected error: {error}");

    let error = evaluate(r#"(define bad (pipe (e4 1) (controls (sustain 2 #t))))"#)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("exceeds the pattern span"),
        "unexpected error: {error}"
    );

    let error = evaluate(r#"(define bad (pattern-from-controls (list (list 'cc 0 64)) 1))"#)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("cc event must be"),
        "unexpected error: {error}"
    );
}

#[test]
fn scheme_errors_and_render_diagnostics_carry_source_locations_and_project_paths() {
    // A bar-length error raised by the Scheme standard library points at the user call site.
    let bad_bar_project = temp_project(
        "bad-bar",
        "(define bad\n  (phrase (bar (c4 1))))\n(define (main) (session 120 (list) (list) (list)))\n",
    );
    let error = format!("{:#}", project::load_project(&bad_bar_project).unwrap_err());
    assert!(
        error.contains("main.scm:2:") && error.contains("bar 1 has 1 beats, expected 4"),
        "unexpected diagnostic: {error}"
    );
    let _ = fs::remove_dir_all(bad_bar_project.parent().unwrap());

    // A routing error during inspect points at the `midi-track` call site.
    let route_project = temp_project(
        "route",
        r#"(define (main)
  (session 120 (list) (list)
    (list (midi-track 'lead
                      (soundfont "assets/soundfonts/florestan-subset.sf2" 0 2 1.0)
                      (list (midi-clip 0 4 (phrase (bar (c4 4)))))
                      'missing-bus
                      (list) 1.0 0.0))))
"#,
    );
    let loaded = project::load_project(&route_project).unwrap();
    let error = render::inspect(&loaded.session, &loaded.root, 16_000)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("src/main.scm:3:") && error.contains("unknown bus"),
        "unexpected diagnostic: {error}"
    );
    let _ = fs::remove_dir_all(route_project.parent().unwrap());

    // Automation cross-reference errors point at the session call site.
    let automation_project = temp_project(
        "automation",
        r#"(define (main)
  (session 120 (list) (list) (list)
    (list (param-event 0 (list 'track "ghost" 'gain) 1.0))))
"#,
    );
    let loaded = project::load_project(&automation_project).unwrap();
    let error = render::inspect(&loaded.session, &loaded.root, 16_000)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("automation[0]")
            && error.contains("unknown track `ghost`")
            && error.contains("src/main.scm:2:"),
        "unexpected diagnostic: {error}"
    );
    let _ = fs::remove_dir_all(automation_project.parent().unwrap());

    // A malformed automation event fails during evaluation and points at its own line.
    let param_project = temp_project(
        "param",
        r#"(define bad
  (param-event 0 (list 'track "lead" 'pan) 2.0))
(define (main) (session 120 (list) (list) (list)))
"#,
    );
    let error = format!("{:#}", project::load_project(&param_project).unwrap_err());
    assert!(
        error.contains("main.scm:2:") && error.contains("outside -1..=1"),
        "unexpected diagnostic: {error}"
    );
    let _ = fs::remove_dir_all(param_project.parent().unwrap());

    // Asset errors include the resolved path and project root, plus source provenance.
    let asset_project = temp_project(
        "asset",
        r#"(define (main)
  (session 120 (list) (list)
    (list (midi-track 'lead
                      (soundfont "assets/soundfonts/does-not-exist.sf2" 0 2 1.0)
                      (list (midi-clip 0 4 (phrase (bar (c4 4)))))
                      'master (list) 1.0 0.0))))
"#,
    );
    let loaded = project::load_project(&asset_project).unwrap();
    let error = render::inspect(&loaded.session, &loaded.root, 16_000)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("src/main.scm:4:")
            && error.contains("does-not-exist.sf2")
            && error.contains("resolved to")
            && error.contains("project root"),
        "unexpected diagnostic: {error}"
    );
    let _ = fs::remove_dir_all(asset_project.parent().unwrap());

    // Plugin errors carry project context too.
    let plugin_project = temp_project(
        "plugin",
        r#"(define (main)
  (session 120 (list) (list)
    (list (midi-track 'lead
                      (vst "assets/missing-plugin.vst3")
                      (list (midi-clip 0 4 (phrase (bar (c4 4)))))
                      'master (list) 1.0 0.0))))
"#,
    );
    let loaded = project::load_project(&plugin_project).unwrap();
    let error = render::inspect(&loaded.session, &loaded.root, 16_000)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("src/main.scm:4:")
            && error.contains("missing-plugin.vst3")
            && error.contains("resolved to")
            && error.contains("project root"),
        "unexpected diagnostic: {error}"
    );
    let _ = fs::remove_dir_all(plugin_project.parent().unwrap());

    // Overlapping clips point at both clip definitions.
    let overlap_project = temp_project(
        "overlap",
        r#"(define (main)
  (session 120 (list) (list)
    (list (midi-track 'lead
                      (soundfont "assets/soundfonts/florestan-subset.sf2" 0 2 1.0)
                      (list (midi-clip 0 4 (phrase (bar (c4 4))))
                            (midi-clip 2 4 (phrase (bar (d4 4)))))
                      'master (list) 1.0 0.0))))
"#,
    );
    let loaded = project::load_project(&overlap_project).unwrap();
    let error = render::inspect(&loaded.session, &loaded.root, 16_000)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("clips overlap")
            && error.contains("src/main.scm:5:")
            && error.contains("src/main.scm:6:"),
        "unexpected diagnostic: {error}"
    );
    let _ = fs::remove_dir_all(overlap_project.parent().unwrap());
}
