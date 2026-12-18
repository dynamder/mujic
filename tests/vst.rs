//! VST3 source, parameter, note-expression and helper-process integration checks.

mod common;

use std::fs;
use std::path::PathBuf;

use common::*;
use mujic::audio::DEFAULT_SAMPLE_RATE;
use mujic::music::*;
use mujic::{render, scheme};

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
