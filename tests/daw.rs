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
        span: b(2, 1),
    };

    let clip = MidiClip {
        at: b(0, 1),
        length: b(1, 1),
        pattern,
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
    };
    let session = Session {
        tempo: 120.0,
        master_fx: vec![],
        buses: vec![],
        tracks: vec![track],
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
        },
        AudioClip {
            at_seconds: 1.0,
            length_seconds: 0.5,
            source: path,
            offset_seconds: 0.25,
            gain: 1.0,
        },
    ];
    let track = simple_audio_track(clips, MASTER_BUS, vec![]);
    let session = Session {
        tempo: 120.0,
        master_fx: vec![],
        buses: vec![],
        tracks: vec![track],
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
            },
            Bus {
                name: "child-bus".to_string(),
                parent: "parent-bus".to_string(),
                fx: vec![],
                gain: 0.9,
                pan: 0.0,
            },
        ],
        tracks: vec![simple_audio_track(vec![clip.clone()], "child-bus", vec![])],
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
    assert!(inspection.warnings.is_empty(), "{:?}", inspection.warnings);
}
