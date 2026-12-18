//! End-to-end checks for the DAW-shaped model: polyphonic MIDI clips, audio clips,
//! track/bus/master routing, SoundFont rendering, fundsp effects and the Scheme API.

use std::f32::consts::TAU;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use hound::{SampleFormat, WavSpec, WavWriter};
use mujic::music::*;
use mujic::{audio::DEFAULT_SAMPLE_RATE, project, render, scheme};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn b(numerator: i64, denominator: i64) -> Beat {
    Beat::new(numerator, denominator)
}

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn write_test_wav(label: &str, sample_rate: u32, seconds: f64, frequency: f32) -> PathBuf {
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

fn simple_audio_track(clips: Vec<AudioClip>, bus: &str, fx: Vec<AudioEffect>) -> Track {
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
fn scheme_vst_note_expression_discovery_reports_missing_plugin() {
    let error = scheme::evaluate_source(
        r#"
(define discovered (vst-note-expressions "definitely-missing-mujic-note-expression.vst3"))
(define (main) (session 120 (list) (list) (list)))
"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("vst-note-expressions")
            && (error.contains("does not exist")
                || error.contains("not found")
                || error.contains("not exist")),
        "unexpected error: {error}"
    );
}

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

#[test]
fn vst_helper_binary_answers_the_isolation_protocol() {
    use std::io::Write;
    let helper = env!("CARGO_BIN_EXE_vst3-host-helper");
    let mut child = std::process::Command::new(helper)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn vst3-host-helper");
    {
        let stdin = child.stdin.as_mut().expect("helper stdin");
        writeln!(stdin, "\"LatencySamples\"").unwrap();
        writeln!(stdin, "\"Shutdown\"").unwrap();
        stdin.flush().unwrap();
    }
    let output = child.wait_with_output().expect("wait for helper");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "helper failed: {output:?}");
    assert!(
        stdout.contains("No plugin loaded"),
        "unexpected helper response: {stdout}"
    );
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
fn scheme_vst_source_and_parameter_targets_are_plain_data() {
    let source = r#"
(define lead
  (midi-track "lead"
              (vst "assets/plugin.vst3"
                   (vst-preset "assets/lead.vstpreset")
                   (vst-param "Cutoff" 0.4)
                   (vst-param 3 0.8))
              (list (midi-clip 0 (bars 1) (phrase (bar (c4 4)))))
              "master"
              (list)
              1.0
              0.0))
(define (main)
  (session 120.0
           (list)
           (list)
           (list lead)
           (list (param-event 0 (list 'track "lead" 'source 'param "Cutoff") 0.2)
                 (param-ramp 0 2 (list 'track "lead" 'source 'param 3) 0.8 0.2))))
"#;
    let session = scheme::evaluate_source(source).unwrap();
    let TrackKind::Midi {
        source: SoundSource::Vst(vst_source),
        ..
    } = &session.tracks[0].kind
    else {
        panic!("expected a VST MIDI track");
    };
    assert_eq!(vst_source.path, "assets/plugin.vst3");
    assert_eq!(vst_source.preset.as_deref(), Some("assets/lead.vstpreset"));
    assert_eq!(
        vst_source.params,
        vec![
            VstParamAssignment {
                param: VstParamRef::Name("Cutoff".to_string()),
                value: 0.4,
            },
            VstParamAssignment {
                param: VstParamRef::Id(3),
                value: 0.8,
            },
        ]
    );
    assert_eq!(
        session.automation[0].target,
        ParamTarget::TrackSourceParam {
            name: "lead".to_string(),
            param: VstParamRef::Name("Cutoff".to_string()),
        }
    );
    assert_eq!(
        session.automation[1].target,
        ParamTarget::TrackSourceParam {
            name: "lead".to_string(),
            param: VstParamRef::Id(3),
        }
    );
}

#[test]
fn scheme_vst_parameters_and_targets_are_validated() {
    let session_with = |source: &str| scheme::evaluate_source(source);
    let track = |source: &str| {
        format!(
            r#"
(define (main)
  (session 120.0
           (list)
           (list)
           (list (midi-track "lead"
                             {source}
                             (list (midi-clip 0 4 (phrase (bar (c4 4)))))
                             "master"
                             (list)
                             1.0
                             0.0))))
"#
        )
    };

    let error = session_with(&track(r#"(vst "plugin.vst3" (vst-param "Cutoff" 1.5))"#))
        .unwrap_err()
        .to_string();
    assert!(error.contains("0..=1"), "unexpected error: {error}");

    let error = session_with(&track(
        r#"(vst "plugin.vst3" (vst-param "Cutoff" 0.2) (vst-param "Cutoff" 0.4))"#,
    ))
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("duplicate VST parameter"),
        "unexpected error: {error}"
    );

    let error = session_with(
        r#"
(define (main)
  (session 120.0 (list) (list)
           (list (midi-track "lead" (vst "plugin.vst3") (list) "master" (list) 1.0 0.0))
           (list (param-event 0 (list 'track "lead" 'source 'param "Cutoff") 2.0))))
"#,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("0..=1"), "unexpected error: {error}");

    let error = session_with(
        r#"
(define (main)
  (session 120.0 (list) (list)
           (list (midi-track "lead" (vst "plugin.vst3") (list) "master" (list) 1.0 0.0))
           (list (param-event 0 (list 'track "lead" 'source 'param) 0.5))))
"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("parameter target") || error.contains("source param"),
        "unexpected error: {error}"
    );
}

#[test]
#[ignore = "set MUJIC_TEST_VST3 to a VST3 instrument path and run with --ignored"]
fn vst3_instrument_renders_offline_when_test_plugin_is_configured() {
    let plugin_path = PathBuf::from(
        std::env::var_os("MUJIC_TEST_VST3").expect("set MUJIC_TEST_VST3 to a VST3 instrument"),
    );
    let mut instrument =
        mujic::vst::VstInstrument::load(&plugin_path, DEFAULT_SAMPLE_RATE, 120.0).unwrap();
    println!("VST info: {:?}", instrument.info());
    println!("VST helper pid: {:?}", instrument.helper_pid());
    if std::env::var("MUJIC_VST3_PROCESS_ISOLATION").is_err() {
        assert!(
            instrument.helper_pid().is_some(),
            "default VST3 hosting should use the isolated helper process"
        );
    }
    for parameter in instrument.parameters() {
        println!(
            "  param {} {:?} unit={:?} value={:.4} default={:.4} steps={} automatable={} read_only={}",
            parameter.id,
            parameter.name,
            parameter.unit,
            parameter.value,
            parameter.default,
            parameter.step_count,
            parameter.automatable,
            parameter.read_only
        );
    }
    assert!(
        !instrument.parameters().is_empty(),
        "test plugin exposes no parameters"
    );

    // Preset save/load round trip, including a parameter override.
    let automatable = instrument
        .parameters()
        .iter()
        .find(|parameter| parameter.automatable && !parameter.read_only)
        .cloned();
    if let Some(parameter) = &automatable {
        let target_value = if parameter.default < 0.5 { 0.75 } else { 0.25 };
        instrument
            .apply_parameter_override(&VstParamRef::Id(parameter.id), target_value)
            .unwrap();
        instrument.reload_parameters().unwrap();
        let loaded = instrument
            .parameters()
            .iter()
            .find(|candidate| candidate.id == parameter.id)
            .unwrap();
        assert!(
            (loaded.value - target_value).abs() < 0.02,
            "parameter value did not change: {} -> {}",
            loaded.value,
            target_value
        );

        let preset =
            std::env::temp_dir().join(format!("mujic-vst-test-{}.vstpreset", std::process::id()));
        instrument.save_preset(&preset).unwrap();
        let mut reloaded =
            mujic::vst::VstInstrument::load(&plugin_path, DEFAULT_SAMPLE_RATE, 120.0).unwrap();
        reloaded.load_preset(&preset).unwrap();
        let restored = reloaded
            .parameters()
            .iter()
            .find(|candidate| candidate.id == parameter.id)
            .unwrap();
        assert!(
            (restored.value - target_value).abs() < 0.02,
            "preset did not restore parameter: {} -> {}",
            restored.value,
            target_value
        );
        let _ = fs::remove_file(&preset);
        // Restore the default before rendering the arrangement below.
        instrument
            .apply_parameter_override(&VstParamRef::Id(parameter.id), parameter.default)
            .unwrap();
        instrument.reload_parameters().unwrap();
    }

    let source_path = plugin_path.to_string_lossy().into_owned();
    let source_param = automatable.as_ref().map(|parameter| VstParamAssignment {
        param: VstParamRef::Id(parameter.id),
        value: parameter.default,
    });
    let volume = instrument
        .parameters()
        .iter()
        .find(|parameter| {
            parameter.name.eq_ignore_ascii_case("master-volume")
                && parameter.automatable
                && !parameter.read_only
        })
        .cloned();
    let automation = volume
        .as_ref()
        .map(|parameter| {
            vec![ParamEvent {
                target: ParamTarget::TrackSourceParam {
                    name: "vst".to_string(),
                    param: VstParamRef::Name(parameter.name.clone()),
                },
                kind: ParamEventKind::Ramp {
                    start: b(0, 1),
                    end: b(1, 1),
                    from: parameter.default,
                    to: (parameter.default + 0.2).min(1.0),
                },
            }]
        })
        .unwrap_or_default();
    let track = Track {
        name: "vst".to_string(),
        kind: TrackKind::Midi {
            source: SoundSource::Vst(VstSource {
                path: source_path,
                preset: None,
                params: source_param.into_iter().collect(),
                source: None,
            }),
            clips: vec![MidiClip {
                at: b(0, 1),
                length: b(1, 1),
                pattern: Pattern {
                    events: Pattern::note(60, b(1, 2), 100).events,
                    controls: vec![
                        ControlEvent {
                            at: b(0, 1),
                            kind: ControlEventKind::ControlChange {
                                controller: 64,
                                value: 127,
                            },
                        },
                        ControlEvent {
                            at: b(0, 1),
                            kind: ControlEventKind::ChannelAftertouch { pressure: 64 },
                        },
                        ControlEvent {
                            at: b(1, 4),
                            kind: ControlEventKind::PitchBend { amount: 0.25 },
                        },
                        ControlEvent {
                            at: b(1, 4),
                            kind: ControlEventKind::PolyAftertouch {
                                pitch: 60,
                                pressure: 48,
                            },
                        },
                        ControlEvent {
                            at: b(1, 1),
                            kind: ControlEventKind::ControlChange {
                                controller: 64,
                                value: 0,
                            },
                        },
                    ],
                    span: b(1, 1),
                },
                source: None,
            }],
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
        automation,
        source: None,
    };
    let inspection = render::inspect(&session, repo_root(), DEFAULT_SAMPLE_RATE).unwrap();
    assert!(
        inspection.tracks[0].source.starts_with("vst("),
        "{}",
        inspection.tracks[0].source
    );
    assert_eq!(inspection.tracks[0].notes, 1);
    let (left, right, report) =
        render::render_samples(&session, repo_root(), DEFAULT_SAMPLE_RATE).unwrap();
    let peak = left
        .iter()
        .chain(right.iter())
        .fold(0.0_f32, |acc, sample| acc.max(sample.abs()));
    println!("Rendered VST track: {report:?}, peak {peak}");
    assert!(
        peak > 0.0005,
        "VST instrument output was silent: {report:?}"
    );
    assert!(left
        .iter()
        .chain(right.iter())
        .all(|sample| sample.is_finite()));

    // The Scheme parameter-enumeration primitive works against the same plugin.
    let escaped = plugin_path
        .to_string_lossy()
        .replace('\\', "/")
        .replace('"', "\\\"");
    let snippet = format!(
        r#"
(define discovered (vst-parameters "{escaped}"))
(define (main)
  (if (null? discovered)
      (error "vst-parameters returned no parameters")
      (session 120.0 (list) (list) (list))))
"#
    );
    let session = scheme::evaluate_source(&snippet).unwrap();
    assert!(session.tracks.is_empty());
}

#[test]
fn scheme_vst_parameters_reports_missing_plugin_path() {
    let error = scheme::evaluate_source(
        r#"
(define discovered (vst-parameters "definitely-missing-mujic-test.vst3"))
(define (main) (session 120.0 (list) (list) (list)))
"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("vst-parameters"),
        "unexpected error: {error}"
    );
    assert!(
        error.contains("does not exist")
            || error.contains("not found")
            || error.contains("not exist"),
        "unexpected error: {error}"
    );
}

#[test]
fn servant_of_the_lake_example_keeps_every_note_and_bar_aligned() {
    let loaded = project::load_project(&repo_root().join("examples/servant-of-the-lake")).unwrap();
    assert_eq!(loaded.session.tempo, 90.0);
    assert_eq!(loaded.session.tracks.len(), 2);

    let inspection = render::inspect(&loaded.session, &loaded.root, 16_000).unwrap();
    assert_eq!(inspection.midi_beats, b(84, 1));
    assert_eq!(inspection.span_seconds, 56.0);
    assert_eq!(
        inspection
            .tracks
            .iter()
            .map(|track| track.notes)
            .sum::<usize>(),
        267
    );
    assert_eq!(
        inspection
            .tracks
            .iter()
            .map(|track| track.dropped_notes + track.trimmed_notes)
            .sum::<usize>(),
        0
    );
    // Remake features: deterministic humanization, CC expression/pedal layers on both hands,
    // and bus/effect parameter automation are all present and survive clip placement intact.
    assert_eq!(loaded.session.automation.len(), 34);
    assert_eq!(
        inspection.automation_events,
        loaded.session.automation.len()
    );
    for track in &inspection.tracks {
        assert!(
            track.controls >= 300,
            "expected performance control events on {}, got {}",
            track.name,
            track.controls
        );
        assert_eq!(
            track.dropped_controls, 0,
            "performance controls were dropped on {}",
            track.name
        );
    }
    assert!(inspection.warnings.is_empty(), "{:?}", inspection.warnings);
}

fn temp_workspace(label: &str) -> PathBuf {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("mujic-daw-{}-{}-{}", std::process::id(), label, id));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn temp_project(label: &str, main_scm: &str) -> PathBuf {
    let workspace = temp_workspace(label);
    let project_dir = workspace.join("diag");
    project::new_project(&project_dir).unwrap();
    fs::write(project_dir.join("src/main.scm"), main_scm).unwrap();
    project_dir
}

fn energy(samples: &[f32]) -> f32 {
    samples.iter().map(|sample| sample * sample).sum()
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

fn render_single_soundfont_track(pattern_expr: &str) -> (Vec<f32>, Vec<f32>) {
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
