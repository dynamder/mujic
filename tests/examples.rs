//! Repository example projects are validated as end-to-end regression fixtures.

mod common;

use common::*;
use mujic::{project, render};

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
