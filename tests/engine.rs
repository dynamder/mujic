//! Engine-level rendering checks: clips, routing, effects tails, SoundFont rendering and range renders.

mod common;

use std::fs;

use common::*;
use mujic::music::*;
use mujic::{render, scheme};

#[test]
fn polyphonic_midi_clip_trims_and_passes_overlapping_notes_to_soundfont() {
    let path = repo_root().join("templates/project/assets/soundfonts/florestan-subset.sf2");
    let bank_source = SoundSource::SoundFont(SoundFontSource {
        path: path.to_string_lossy().into_owned(),
        bank: 0,
        program: 2,
        gain: 1.0,
        source: None,
    });

    let pattern = Pattern {
        events: vec![
            // Three simultaneous notes with different durations (a chord that rings on).
            NoteEvent {
                start: b(0, 1),
                duration: b(1, 1),
                pitch: 60,
                velocity: 100,
            },
            NoteEvent {
                start: b(0, 1),
                duration: b(1, 2),
                pitch: 64,
                velocity: 95,
            },
            NoteEvent {
                start: b(0, 1),
                duration: b(1, 4),
                pitch: 67,
                velocity: 90,
            },
            // Starts inside the clip, but its duration crosses the clip boundary: trimmed.
            NoteEvent {
                start: b(1, 2),
                duration: b(3, 4),
                pitch: 72,
                velocity: 100,
            },
            // Starts exactly at the clip end: never sounds (dropped).
            NoteEvent {
                start: b(1, 1),
                duration: b(1, 2),
                pitch: 74,
                velocity: 100,
            },
        ],
        controls: vec![],
        span: b(2, 1),
    };

    let clip = MidiClip {
        at: b(0, 1),
        length: b(1, 1),
        pattern,
        source: None,
    };
    let track = Track {
        name: "keys".to_string(),
        kind: TrackKind::Midi {
            source: bank_source,
            clips: vec![clip],
        },
        bus: MASTER_BUS.to_string(),
        fx: vec![],
        gain: 1.0,
        pan: 0.0,
        source: None,
    };
    let session = Session {
        tempo: 120.0,
        master_fx: vec![],
        buses: vec![],
        tracks: vec![track],
        automation: vec![],
        source: None,
    };

    let inspection = render::inspect(&session, repo_root(), 16_000).unwrap();
    assert_eq!(inspection.midi_beats, b(1, 1));
    assert_eq!(inspection.midi_beats_text, "1");
    assert_eq!(inspection.audio_span_seconds, 0.0);
    let summary = &inspection.tracks[0];
    assert_eq!(summary.kind, "midi");
    assert_eq!(summary.clips, 1);
    assert_eq!(summary.notes, 4);
    assert_eq!(summary.dropped_notes, 1);
    assert_eq!(summary.trimmed_notes, 1);
    assert!(summary.source.contains("Piano"), "{}", summary.source);

    let (left, right, report) = render::render_samples(&session, repo_root(), 16_000).unwrap();
    assert_eq!(left.len(), right.len());
    assert_eq!(left.len(), report.frames);
    assert!(
        report.peak > 0.002,
        "SoundFont output was silent: {report:?}"
    );
    assert!(report.peak <= 0.97);
    assert!(report.seconds >= 0.5, "session span is 0.5s: {report:?}");
    assert!(left.iter().any(|sample| sample.abs() > 0.002));
}

#[test]
fn audio_track_plays_resampled_clips_in_linear_order() {
    let wav = write_test_wav("audio-track", 44_100, 2.0, 330.0);
    let path = wav.to_string_lossy().into_owned();
    // Audio clips are positioned in real seconds: clip 1 is 0..1s, clip 2 is 1..1.5s.
    let clips = vec![
        AudioClip {
            at_seconds: 0.0,
            length_seconds: 1.0,
            source: path.clone(),
            offset_seconds: 0.0,
            gain: 0.5,
            source_location: None,
        },
        AudioClip {
            at_seconds: 1.0,
            length_seconds: 0.5,
            source: path,
            offset_seconds: 0.25,
            gain: 1.0,
            source_location: None,
        },
    ];
    let track = simple_audio_track(clips, MASTER_BUS, vec![]);
    let session = Session {
        tempo: 120.0,
        master_fx: vec![],
        buses: vec![],
        tracks: vec![track],
        automation: vec![],
        source: None,
    };

    let inspection = render::inspect(&session, repo_root(), 16_000).unwrap();
    assert_eq!(inspection.midi_beats, b(0, 1));
    assert_eq!(inspection.midi_beats_text, "0");
    assert_eq!(inspection.audio_span_seconds, 1.5);
    assert_eq!(inspection.span_seconds, 1.5);
    assert_eq!(inspection.tracks[0].kind, "audio");
    assert_eq!(inspection.tracks[0].clips, 2);
    assert!(inspection.warnings.is_empty(), "{:?}", inspection.warnings);

    let (left, right, report) = render::render_samples(&session, repo_root(), 16_000).unwrap();
    assert_eq!(left.len(), right.len());
    assert!(report.seconds >= 1.5);
    let peak = left
        .iter()
        .chain(right.iter())
        .fold(0.0_f32, |acc, sample| acc.max(sample.abs()));
    assert!(
        peak > 0.05,
        "resampled audio clip was too quiet: peak {peak}"
    );
    assert!(left.iter().all(|sample| sample.is_finite()));
    let _ = fs::remove_file(&wav);
}

#[test]
fn track_and_bus_effects_are_chained_and_keep_their_tails() {
    // 0.125 seconds of audio on the real-time axis.
    let wav = write_test_wav("fx-tail", 16_000, 0.125, 440.0);
    let clip = AudioClip {
        at_seconds: 0.0,
        length_seconds: 0.125,
        source: wav.to_string_lossy().into_owned(),
        offset_seconds: 0.0,
        gain: 1.0,
        source_location: None,
    };
    let bus = Bus {
        name: "wet-bus".to_string(),
        parent: MASTER_BUS.to_string(),
        fx: vec![AudioEffect::Delay {
            time: 0.05,
            feedback: 0.5,
            mix: 0.6,
        }],
        gain: 1.0,
        pan: 0.0,
        source: None,
    };
    let track = simple_audio_track(vec![clip], "wet-bus", vec![]);
    let session = Session {
        tempo: 120.0,
        master_fx: vec![AudioEffect::Reverb {
            room_size: 5.0,
            decay: 0.2,
            damping: 0.5,
            mix: 0.2,
        }],
        buses: vec![bus],
        tracks: vec![track],
        automation: vec![],
        source: None,
    };

    let inspection = render::inspect(&session, repo_root(), 16_000).unwrap();
    assert!(
        inspection.render_seconds > 0.75,
        "expected delay + reverb tails, got {}",
        inspection.render_seconds
    );

    let (left, right, report) = render::render_samples(&session, repo_root(), 16_000).unwrap();
    assert_eq!(left.len(), right.len());
    let span_frames = (0.125 * 16_000.0) as usize;
    let tail_energy: f32 = left[span_frames + 400..]
        .iter()
        .chain(right[span_frames + 400..].iter())
        .map(|sample| sample * sample)
        .sum();
    assert!(
        tail_energy > 0.001,
        "expected audible effect tails after the clip ends"
    );
    assert!(report.seconds > 0.25);
    assert!(report.peak.is_finite());
    assert!(left.iter().all(|sample| sample.is_finite()));
    let _ = fs::remove_file(&wav);
}

#[test]
fn bus_routing_and_track_graph_are_validated() {
    let wav = write_test_wav("validation", 16_000, 0.5, 220.0);
    let path = wav.to_string_lossy().into_owned();

    let clip = AudioClip {
        at_seconds: 0.0,
        length_seconds: 1.0,
        source: path.clone(),
        offset_seconds: 0.0,
        gain: 1.0,
        source_location: None,
    };

    // Nested buses: child -> parent -> master.
    let session = Session {
        tempo: 120.0,
        master_fx: vec![],
        buses: vec![
            Bus {
                name: "parent-bus".to_string(),
                parent: MASTER_BUS.to_string(),
                fx: vec![],
                gain: 0.9,
                pan: 0.0,
                source: None,
            },
            Bus {
                name: "child-bus".to_string(),
                parent: "parent-bus".to_string(),
                fx: vec![],
                gain: 0.9,
                pan: 0.0,
                source: None,
            },
        ],
        tracks: vec![simple_audio_track(vec![clip.clone()], "child-bus", vec![])],
        automation: vec![],
        source: None,
    };
    let (left, right, report) = render::render_samples(&session, repo_root(), 16_000).unwrap();
    assert_eq!(left.len(), right.len());
    assert!(report.peak > 0.05);

    // Unknown bus parent.
    let mut bad = session.clone();
    bad.buses[0].parent = "missing".to_string();
    let error = render::inspect(&bad, repo_root(), 16_000)
        .unwrap_err()
        .to_string();
    assert!(error.contains("unknown parent"), "{error}");

    // Bus cycle: parent-bus -> child-bus -> parent-bus.
    let mut cycle = session.clone();
    cycle.buses[0].parent = "child-bus".to_string();
    let error = render::inspect(&cycle, repo_root(), 16_000)
        .unwrap_err()
        .to_string();
    assert!(error.contains("cycle"), "{error}");

    // Track routed to an unknown bus.
    let mut bad_route = session.clone();
    bad_route.tracks[0].bus = "nowhere".to_string();
    let error = render::inspect(&bad_route, repo_root(), 16_000)
        .unwrap_err()
        .to_string();
    assert!(error.contains("unknown bus"), "{error}");

    // Overlapping clips on one track.
    let mut overlap = session.clone();
    overlap.tracks[0] = simple_audio_track(
        vec![
            clip.clone(),
            AudioClip {
                at_seconds: 0.5,
                length_seconds: 1.0,
                source: path.clone(),
                offset_seconds: 0.0,
                gain: 1.0,
                source_location: None,
            },
        ],
        "child-bus",
        vec![],
    );
    let error = render::inspect(&overlap, repo_root(), 16_000)
        .unwrap_err()
        .to_string();
    assert!(error.contains("overlap"), "{error}");

    // Duplicate track names.
    let mut duplicate = session.clone();
    let mut second = simple_audio_track(vec![clip], MASTER_BUS, vec![]);
    second.name = "loop".to_string();
    duplicate.tracks.push(second);
    let error = render::inspect(&duplicate, repo_root(), 16_000)
        .unwrap_err()
        .to_string();
    assert!(error.contains("duplicate track"), "{error}");

    let _ = fs::remove_file(&wav);
}

#[test]
fn render_range_matches_full_mix_slice_and_validates_bounds() {
    let source = r#"
(define (main)
  (session 60
           (pipe (fx) (audio-reverb 10.0 0.3 0.5 0.3))
           (list)
           (list (midi-track 'piano
                             (soundfont "templates/project/assets/soundfonts/florestan-subset.sf2" 0 2 1.0)
                             (list (midi-clip 0 4
                                              (phrase (bar (c4 1) (silence 3)))))
                             'master (list) 0.5 0.0))))
"#;
    let session = scheme::evaluate_source(source).unwrap();
    let sample_rate = 16_000;
    let (full_left, full_right, full_report) =
        render::render_samples(&session, repo_root(), sample_rate).unwrap();
    let range = render::RenderRange {
        start_seconds: 0.5,
        duration_seconds: Some(1.0),
    };
    let (left, right, report) =
        render::render_range(&session, repo_root(), sample_rate, range).unwrap();
    assert_eq!(report.frames, 16_000);
    assert_eq!(left.len(), 16_000);
    assert!((report.seconds - 1.0).abs() < 1e-9);
    assert!(full_report.frames >= 32_000);
    let mut max_difference = 0.0_f32;
    for index in 0..left.len() {
        max_difference = max_difference
            .max((left[index] - full_left[8_000 + index]).abs())
            .max((right[index] - full_right[8_000 + index]).abs());
    }
    assert!(
        max_difference < 1e-3,
        "range render should match the full-mix slice, max difference {max_difference}"
    );

    // A window without a duration runs to the natural end and trims trailing padding.
    let tail_range = render::RenderRange {
        start_seconds: 0.0,
        duration_seconds: None,
    };
    let (tail_left, tail_right, tail_report) =
        render::render_range(&session, repo_root(), sample_rate, tail_range).unwrap();
    assert!(tail_report.frames <= full_report.frames);
    assert!(tail_left.len() == tail_right.len());
    assert!(tail_report.frames >= 16_000);

    // Duration extending past the natural end is clamped, and invalid ranges are explicit.
    let clamped = render::RenderRange {
        start_seconds: 1.0,
        duration_seconds: Some(999.0),
    };
    let (_, _, clamped_report) =
        render::render_range(&session, repo_root(), sample_rate, clamped).unwrap();
    assert!(clamped_report.frames > 0);
    assert!(
        clamped_report.seconds < 8.0,
        "duration should clamp to the remaining render: {clamped_report:?}"
    );
    let error = render::render_range(
        &session,
        repo_root(),
        sample_rate,
        render::RenderRange {
            start_seconds: 1_000.0,
            duration_seconds: Some(1.0),
        },
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("beyond the session render length"),
        "unexpected error: {error}"
    );
    let error = render::render_range(
        &session,
        repo_root(),
        sample_rate,
        render::RenderRange {
            start_seconds: 0.0,
            duration_seconds: Some(-1.0),
        },
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("duration must be a finite positive"),
        "unexpected error: {error}"
    );
}

#[test]
fn soundfont_rendering_honors_sustain_expression_and_pitch_bend() {
    // One beat (1 second at 60 BPM) note followed by three beats of rest.
    let notes = r#"(phrase (bar (c4 1) (silence 3)))"#;

    let (plain_left, plain_right) = render_single_soundfont_track(notes);
    let pedaled_pattern = format!("(pipe {notes} (controls (sustain 0 #t) (sustain 3 #f)))");
    let (pedaled_left, pedaled_right) = render_single_soundfont_track(&pedaled_pattern);
    let release_window = 24_000..40_000; // 1.5s..2.5s, well after the 1s note-off
    let plain_tail =
        energy(&plain_left[release_window.clone()]) + energy(&plain_right[release_window.clone()]);
    let pedaled_tail =
        energy(&pedaled_left[release_window.clone()]) + energy(&pedaled_right[release_window]);
    assert!(
        pedaled_tail > plain_tail * 4.0 && pedaled_tail > 1e-4,
        "sustain pedal did not hold the note: plain {plain_tail}, pedaled {pedaled_tail}"
    );

    // Expression CC11 at 0 and then 0 at beat 2 should silence the sustained note.
    let sustained_note = r#"(c4 4)"#;
    let (plain_left, plain_right) = render_single_soundfont_track(sustained_note);
    let expression_pattern =
        format!("(pipe {sustained_note} (controls (expression 0 127) (expression 2 0)))");
    let (quiet_left, quiet_right) = render_single_soundfont_track(&expression_pattern);
    let early = energy(&plain_left[..16_000]) + energy(&plain_right[..16_000]);
    let late_plain = energy(&plain_left[40_000..56_000]) + energy(&plain_right[40_000..56_000]);
    let late_quiet = energy(&quiet_left[40_000..56_000]) + energy(&quiet_right[40_000..56_000]);
    assert!(early > 1e-3, "plain note rendered silent: {early}");
    assert!(
        late_quiet < late_plain * 0.05,
        "expression CC11 did not attenuate the note: plain {late_plain}, quiet {late_quiet}"
    );

    // Pitch bend +1 (full upward range) must clearly change the waveform.
    let (plain_left, _) = render_single_soundfont_track(sustained_note);
    let bent_pattern = format!("(pipe {sustained_note} (controls (pitch-bend 0 1.0)))");
    let (bent_left, _) = render_single_soundfont_track(&bent_pattern);
    let plain_energy = energy(&plain_left[..16_000]);
    let difference = plain_left[..16_000]
        .iter()
        .zip(bent_left[..16_000].iter())
        .map(|(a, b)| (a - b) * (a - b))
        .sum::<f32>();
    assert!(plain_energy > 1e-3);
    assert!(
        difference > plain_energy * 0.01,
        "pitch bend did not affect the SoundFont output: plain {plain_energy}, difference {difference}"
    );
}
