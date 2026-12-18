//! Scheme composition standard-library checks: deterministic RNG, Euclid, scales, chords and groove.

mod common;

use common::*;
use mujic::music::{Beat, ControlEvent, ControlEventKind, MidiClip, TrackKind};
use mujic::scheme;

#[test]
fn scheme_stdlib_random_euclid_scales_chords_voice_leading_and_groove() {
    let source = r#"
(define (pitches->events pitches)
  (let loop ([rest pitches] [index 0] [events (list)])
    (if (null? rest)
        (reverse events)
        (loop (cdr rest) (+ index 1)
              (cons (list index 1 (car rest) 90) events)))))

(define (pitches->pattern pitches)
  (pattern-from-events (pitches->events pitches) (length pitches)))

(define random-a
  (pitches->pattern
    (map (lambda (index) (random-int 123 index 12)) (range 8))))
(define random-b
  (pitches->pattern
    (map (lambda (index) (random-int 123 index 12)) (range 8))))
(define random-c
  (pitches->pattern
    (map (lambda (index) (random-int 456 index 12)) (range 8))))

(define euclid-pat (euclid-notes 3 8 1/2 'c4))
(define scale-pat (scale-notes 'c4 'major 1/2))
(define chord-pat (chord-notes 'c4 'major7 2))
(define lead-pat (pitches->pattern (voice-lead '(60 64 67) '(65 69 72))))
(define leading-pat
  (pitches->pattern
    (apply append
           (voice-leading '((60 64 67) (65 69 72) (67 71 74))))))

(define groove-base
  (pipe (seq (c4 1/2) (d4 1/2) (e4 1/2) (f4 1/2))
        (controls (sustain 1/2 #t))))
(define swung (pipe groove-base (swing 1/3)))
(define human-a (pipe (seq (c4 1) (d4 1) (e4 1) (f4 1)) (humanize 777 1/64 8)))
(define human-b (pipe (seq (c4 1) (d4 1) (e4 1) (f4 1)) (humanize 777 1/64 8)))
(define human-c (pipe (seq (c4 1) (d4 1) (e4 1) (f4 1)) (humanize 778 1/64 8)))

(define (main)
  (session 120 (list) (list)
    (list (midi-track 'lead
                      (soundfont "templates/project/assets/soundfonts/florestan-subset.sf2" 0 2 1.0)
                      (list (midi-clip 0 32 random-a)
                            (midi-clip 32 32 random-b)
                            (midi-clip 64 32 random-c)
                            (midi-clip 96 8 euclid-pat)
                            (midi-clip 104 8 scale-pat)
                            (midi-clip 112 8 chord-pat)
                            (midi-clip 120 8 lead-pat)
                            (midi-clip 128 16 leading-pat)
                            (midi-clip 144 8 swung)
                            (midi-clip 152 8 human-a)
                            (midi-clip 160 8 human-b)
                            (midi-clip 168 8 human-c))
                      'master (list) 1.0 0.0))))
"#;
    let session = scheme::evaluate_source(source).unwrap();
    let TrackKind::Midi { clips, .. } = &session.tracks[0].kind else {
        panic!("expected MIDI track");
    };
    let pitches = |clip: &MidiClip| -> Vec<i32> {
        clip.pattern
            .events
            .iter()
            .map(|event| event.pitch)
            .collect()
    };
    let starts = |clip: &MidiClip| -> Vec<Beat> {
        clip.pattern
            .events
            .iter()
            .map(|event| event.start)
            .collect()
    };

    // Deterministic seeded randomness: same seed/index produces identical events; another
    // seed differs.
    assert_eq!(clips[0].pattern, clips[1].pattern);
    assert_ne!(clips[0].pattern, clips[2].pattern);
    assert!(pitches(&clips[0])
        .iter()
        .all(|pitch| (0..12).contains(pitch)));
    assert_eq!(clips[0].pattern.events.len(), 8);

    // Euclid E(3,8) = 10010010: onsets at steps 0, 3 and 6.
    assert_eq!(starts(&clips[3]), vec![b(0, 1), b(3, 2), b(3, 1)]);
    assert!(clips[3]
        .pattern
        .events
        .iter()
        .all(|event| event.duration == b(1, 2) && event.pitch == 60));
    assert_eq!(clips[3].pattern.span, b(4, 1));

    // Scale and chord helpers.
    assert_eq!(pitches(&clips[4]), vec![60, 62, 64, 65, 67, 69, 71, 72]);
    assert_eq!(clips[4].pattern.span, b(4, 1));
    assert_eq!(pitches(&clips[5]), vec![60, 64, 67, 71]);
    assert!(clips[5]
        .pattern
        .events
        .iter()
        .all(|event| event.start == b(0, 1) && event.duration == b(2, 1) && event.pitch != 0));

    // Voice leading chooses smooth octave placements: C-E-G -> F-A-C becomes C4-F4-A4.
    assert_eq!(pitches(&clips[6]), vec![60, 65, 69]);
    assert_eq!(clips[7].pattern.events.len(), 9);
    // Each of the three smoothed chords keeps the target pitch classes.
    for (chord_index, expected_classes) in [[0i32, 4, 7], [0, 5, 9], [2, 7, 11]]
        .into_iter()
        .enumerate()
    {
        let mut actual: Vec<i32> = pitches(&clips[7])[chord_index * 3..chord_index * 3 + 3]
            .iter()
            .map(|pitch| pitch.rem_euclid(12))
            .collect();
        let mut expected = expected_classes.to_vec();
        actual.sort_unstable();
        expected.sort_unstable();
        assert_eq!(actual, expected, "chord {chord_index} pitch classes");
    }

    // Swing shifts off-beat eighth notes later and expands span when needed; controls swing too.
    assert_eq!(starts(&clips[8]), vec![b(0, 1), b(2, 3), b(1, 1), b(5, 3)]);
    assert_eq!(clips[8].pattern.span, b(13, 6));
    assert_eq!(
        clips[8].pattern.controls[0],
        ControlEvent {
            at: b(2, 3),
            kind: ControlEventKind::ControlChange {
                controller: 64,
                value: 127,
            },
        }
    );

    // Humanize is deterministic for a seed, bounded by the requested timing/velocity ranges,
    // and changes with a different seed.
    assert_eq!(clips[9].pattern, clips[10].pattern);
    assert_ne!(clips[9].pattern, clips[11].pattern);
    for (event, base_start) in clips[9].pattern.events.iter().zip([0.0_f64, 1.0, 2.0, 3.0]) {
        let start = *event.start.numer() as f64 / *event.start.denom() as f64;
        assert!(
            (start - base_start).abs() <= 1.0 / 64.0 + 1e-9,
            "humanized start {start} too far from {base_start}"
        );
        assert!((1..=127).contains(&event.velocity));
        assert!((event.velocity - 90).abs() <= 8);
    }

    // Input validation errors are explicit.
    for (body, needle) in [
        ("(define bad (rng -1))", "non-negative exact integer"),
        ("(define bad (euclid 5 4))", "0 <= hits <= steps"),
        ("(define bad (scale-pitches 'c4 'madeup))", "unknown scale"),
        (
            "(define bad (voice-lead '(60) '(64) 0 5))",
            "at least one octave",
        ),
        ("(define bad (humanize 1 -1 8))", "timing >= 0"),
    ] {
        let error = scheme::evaluate_source(&format!(
            "{body}\n(define (main) (session 120 (list) (list) (list)))"
        ))
        .unwrap_err()
        .to_string();
        assert!(
            error.contains(needle),
            "expected `{needle}` in error for {body}: {error}"
        );
    }
}

#[test]
fn scheme_stdlib_rng_helpers_are_deterministic_and_bounded() {
    let source = r#"
(define (pitches->events pitches)
  (let loop ([rest pitches] [index 0] [events (list)])
    (if (null? rest)
        (reverse events)
        (loop (cdr rest) (+ index 1)
              (cons (list index 1 (car rest) 90) events)))))

(define (pitches->pattern pitches)
  (pattern-from-events (pitches->events pitches) (length pitches)))

(define (rng-values state count)
  (if (= count 0)
      (list)
      (let* ([next (rng-next state)]
             [value (car next)]
             [next-state (cadr next)])
        (cons value (rng-values next-state (- count 1))))))

(define (float->pitch value)
  (+ 48 (exact (floor (* 12 value)))))

(define float-a
  (pitches->pattern
    (map (lambda (index) (float->pitch (random-float 42 index))) (range 12))))
(define float-b
  (pitches->pattern
    (map (lambda (index) (float->pitch (random-float 42 index))) (range 12))))
(define sequence-a
  (pitches->pattern (map float->pitch (random-sequence 77 12))))
(define sequence-b
  (pitches->pattern (map float->pitch (rng-values (rng 77) 12))))
(define choices
  (pitches->pattern
    (map (lambda (index) (random-choice 5 index '(60 62 64 65))) (range 12))))
(define chances
  (pitches->pattern
    (map (lambda (index) (if (chance 9 index 1/3) 72 60)) (range 24))))

(define (main)
  (session 120 (list) (list)
    (list (midi-track 'lead
                      (soundfont "templates/project/assets/soundfonts/florestan-subset.sf2" 0 2 1.0)
                      (list (midi-clip 0 32 float-a)
                            (midi-clip 32 32 float-b)
                            (midi-clip 64 32 sequence-a)
                            (midi-clip 96 32 sequence-b)
                            (midi-clip 128 32 choices)
                            (midi-clip 160 32 chances))
                      'master (list) 1.0 0.0))))
"#;
    let session = scheme::evaluate_source(source).unwrap();
    let TrackKind::Midi { clips, .. } = &session.tracks[0].kind else {
        panic!("expected MIDI track");
    };
    let pitches = |clip: &MidiClip| -> Vec<i32> {
        clip.pattern
            .events
            .iter()
            .map(|event| event.pitch)
            .collect()
    };
    assert_eq!(clips[0].pattern, clips[1].pattern);
    assert_eq!(clips[2].pattern, clips[3].pattern);
    assert_eq!(pitches(&clips[0]).len(), 12);
    assert!(pitches(&clips[0])
        .iter()
        .all(|pitch| (48..60).contains(pitch)));
    let chosen = pitches(&clips[4]);
    assert_eq!(chosen.len(), 12);
    assert!(chosen.iter().all(|pitch| [60, 62, 64, 65].contains(pitch)));
    assert!(chosen.iter().any(|pitch| *pitch != chosen[0]));
    let chance = pitches(&clips[5]);
    assert_eq!(chance.len(), 24);
    assert!(chance.iter().all(|pitch| *pitch == 60 || *pitch == 72));
    assert!(chance.contains(&72));
    assert!(chance.contains(&60));
}
