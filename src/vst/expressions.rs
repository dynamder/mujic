use vst3_host::midi::{NoteExpressionInfo, NoteExpressionType};

use crate::music::TimedNote;

/// One per-note expression dimension advertised by a plugin (`INoteExpressionController`).
/// Values are normalized 0..=1; bipolar dimensions (pan, tuning) center at 0.5.
#[derive(Clone, Debug, PartialEq)]
pub struct VstNoteExpressionInfo {
    /// VST3 note-expression type ID (0..5 are standard; custom IDs are plugin-defined).
    pub kind: u32,
    pub title: String,
    pub short_title: String,
    pub units: String,
    pub min: f64,
    pub max: f64,
    pub default_value: f64,
    pub step_count: i32,
    pub is_bipolar: bool,
    pub is_one_shot: bool,
    pub is_absolute: bool,
}

fn note_expression_type_id(kind: NoteExpressionType) -> Option<u32> {
    match kind {
        NoteExpressionType::Volume => Some(0),
        NoteExpressionType::Pan => Some(1),
        NoteExpressionType::Tuning => Some(2),
        NoteExpressionType::Vibrato => Some(3),
        NoteExpressionType::Expression => Some(4),
        NoteExpressionType::Brightness => Some(5),
        NoteExpressionType::Custom(id) => Some(id),
        _ => None,
    }
}

pub(super) fn host_note_expression_type(kind: u32) -> NoteExpressionType {
    match kind {
        0 => NoteExpressionType::Volume,
        1 => NoteExpressionType::Pan,
        2 => NoteExpressionType::Tuning,
        3 => NoteExpressionType::Vibrato,
        4 => NoteExpressionType::Expression,
        5 => NoteExpressionType::Brightness,
        other => NoteExpressionType::Custom(other),
    }
}

/// Resolve a per-note expression frame/pitch to the most recently started note of that
/// pitch that is still sounding at `frame`. This is shared by the renderer and unit tests.
pub(super) fn resolve_note_expression_target(
    notes: &[TimedNote],
    total_frames: usize,
    frame: usize,
    pitch: i32,
) -> Option<usize> {
    notes
        .iter()
        .enumerate()
        .filter(|(_, note)| {
            let effective_end = note.end_frame.min(total_frames);
            note.pitch == pitch
                && note.start_frame < total_frames
                && effective_end > note.start_frame
                && note.start_frame <= frame
                && frame < effective_end
        })
        .max_by_key(|(note_index, note)| (note.start_frame, *note_index))
        .map(|(note_index, _)| note_index)
}

pub(super) fn from_host_note_expression(info: NoteExpressionInfo) -> Option<VstNoteExpressionInfo> {
    Some(VstNoteExpressionInfo {
        kind: note_expression_type_id(info.kind)?,
        title: info.title,
        short_title: info.short_title,
        units: info.units,
        min: info.min,
        max: info.max,
        default_value: info.default_value,
        step_count: info.step_count,
        is_bipolar: info.is_bipolar,
        is_one_shot: info.is_one_shot,
        is_absolute: info.is_absolute,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_expression_targets_latest_active_note_of_pitch() {
        let notes = vec![
            TimedNote {
                start_frame: 0,
                end_frame: 100,
                pitch: 60,
                velocity: 90,
            },
            TimedNote {
                start_frame: 50,
                end_frame: 200,
                pitch: 60,
                velocity: 90,
            },
            TimedNote {
                start_frame: 10,
                end_frame: 300,
                pitch: 64,
                velocity: 90,
            },
        ];
        assert_eq!(
            resolve_note_expression_target(&notes, 1_000, 20, 60),
            Some(0)
        );
        assert_eq!(
            resolve_note_expression_target(&notes, 1_000, 60, 60),
            Some(1)
        );
        assert_eq!(
            resolve_note_expression_target(&notes, 1_000, 50, 60),
            Some(1)
        );
        assert_eq!(
            resolve_note_expression_target(&notes, 1_000, 199, 60),
            Some(1)
        );
        assert_eq!(resolve_note_expression_target(&notes, 1_000, 200, 60), None);
        assert_eq!(
            resolve_note_expression_target(&notes, 1_000, 10, 64),
            Some(2)
        );
        assert_eq!(resolve_note_expression_target(&notes, 1_000, 9, 64), None);
        assert_eq!(resolve_note_expression_target(&notes, 100, 100, 64), None);
        assert_eq!(host_note_expression_type(0), NoteExpressionType::Volume);
        assert_eq!(host_note_expression_type(5), NoteExpressionType::Brightness);
        assert_eq!(
            host_note_expression_type(100_001),
            NoteExpressionType::Custom(100_001)
        );
    }
}
