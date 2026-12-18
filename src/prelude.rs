//! The Scheme prelude is embedded into the binary at compile time.
//!
//! Pitch names such as `e4`, `cs4` and `bb2` are bound to Scheme voices at load time.
//! They are generated here instead of being written out by hand so every MIDI pitch
//! 0..=127 is guaranteed to be available.

pub const PRELUDE: &str = include_str!("prelude.scm");

const SHARP_NAMES: [&str; 12] = [
    "c", "cs", "d", "ds", "e", "f", "fs", "g", "gs", "a", "as", "b",
];
const FLAT_NAMES: [Option<&str>; 12] = [
    None,
    Some("db"),
    None,
    Some("eb"),
    None,
    None,
    Some("gb"),
    None,
    Some("ab"),
    None,
    Some("bb"),
    None,
];

/// Every pitch name bound by the prelude together with its expected MIDI pitch.
pub fn pitch_names() -> Vec<(String, i32)> {
    let mut names = Vec::new();
    for midi in 0..=127 {
        let octave = midi / 12 - 1;
        let pitch_class = (midi % 12) as usize;
        names.push((format!("{}{octave}", SHARP_NAMES[pitch_class]), midi));
        if let Some(flat) = FLAT_NAMES[pitch_class] {
            names.push((format!("{flat}{octave}"), midi));
        }
    }
    names
}

/// Scheme definitions binding each pitch name to a voice, e.g. `(define e4 (pitch-voice 'e4))`.
pub fn pitch_bindings() -> String {
    let mut source = String::from(
        "\n;; Pitch voices: (c4 duration [velocity]) -> Pattern, covering MIDI 0..=127.\n\
         ;; Sharp names use `s` (cs4), flat aliases use `b` (db4, bb2).\n",
    );
    for (name, _) in pitch_names() {
        source.push_str(&format!("(define {name} (pitch-voice '{name}))\n"));
    }
    source
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::music::parse_pitch_text;
    use std::collections::HashSet;

    #[test]
    fn generated_pitch_names_are_valid_midi_and_parse_back() {
        let names = pitch_names();
        let mut seen = HashSet::new();
        for (name, midi) in &names {
            assert!(seen.insert(name.clone()), "duplicate pitch name `{name}`");
            assert_eq!(
                parse_pitch_text(name).unwrap(),
                *midi,
                "name `{name}` did not parse to {midi}"
            );
        }
        assert!(seen.contains("c4"));
        assert!(seen.contains("e4"));
        assert!(seen.contains("fs4"));
        assert!(seen.contains("bb2"));
        assert!(seen.contains("c-1"));
        assert!(seen.contains("g9"));
        assert_eq!(parse_pitch_text("e4").unwrap(), 64);
    }

    #[test]
    fn pitch_bindings_define_every_generated_name() {
        let bindings = pitch_bindings();
        for (name, _) in pitch_names() {
            let definition = format!("(define {name} (pitch-voice '{name}))");
            assert!(
                bindings.contains(&definition),
                "missing generated definition `{definition}`"
            );
        }
    }
}
