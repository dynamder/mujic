//! DAW-shaped music values shared by the Scheme primitives, the validator, and the renderer.
//!
//! The model is a small offline DAW:
//!
//! ```text
//! Session { tempo, master_fx, buses, tracks }
//!   Track { name, kind: Midi { source, clips } | Audio { clips }, bus, fx, gain, pan }
//!     MidiClip  { at_beats, length_beats, pattern: Pattern }  // beats/bars, polyphonic notes
//!     AudioClip { at_seconds, length_seconds, source wav, offset_seconds, gain } // real seconds
//!   Bus { name, parent, fx, gain, pan }
//! ```
//!
//! MIDI time is kept in exact rational beats; audio clips use real seconds. Tempo,
//! instruments, audio effects and mixing live in this same value; conversion to samples
//! only happens while inspecting or rendering.
//!
//! Pipeline: Pattern -> (SoundFont or audio clip) -> track FX -> bus FX -> master FX -> WAV.

use num_rational::Rational64;
use steel::rvals::Custom;

/// Musical time in beats, stored as an exact rational number.
pub type Beat = Rational64;

/// Name of the implicit master bus. It cannot be used as a user-defined bus or track name.
pub const MASTER_BUS: &str = "master";

// ---------------------------------------------------------------------------
// Symbolic MIDI-like layer: Pattern
// ---------------------------------------------------------------------------

/// A single note inside a pattern or MIDI clip. Notes may overlap in time freely.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteEvent {
    pub start: Beat,
    pub duration: Beat,
    pub pitch: i32,
    pub velocity: i32,
}

impl NoteEvent {
    pub fn end(&self) -> Beat {
        self.start + self.duration
    }
}

/// A polyphonic symbolic phrase in clip-local beats: notes can start at the same time
/// and can overlap one another. It carries no instrument or track information.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Pattern {
    pub events: Vec<NoteEvent>,
    pub span: Beat,
}

impl Custom for Pattern {}

impl Pattern {
    pub fn empty() -> Self {
        Self {
            events: Vec::new(),
            span: Beat::from_integer(0),
        }
    }

    pub fn note(pitch: i32, duration: Beat, velocity: i32) -> Self {
        Self {
            events: vec![NoteEvent {
                start: Beat::from_integer(0),
                duration,
                pitch,
                velocity,
            }],
            span: duration,
        }
    }

    pub fn rest(duration: Beat) -> Self {
        Self {
            events: Vec::new(),
            span: duration,
        }
    }

    /// Place `other` after `self`; its events are shifted by the span of `self`.
    pub fn seq(&self, other: &Self) -> Self {
        let mut events = self.events.clone();
        events.extend(other.events.iter().map(|event| NoteEvent {
            start: event.start + self.span,
            ..event.clone()
        }));
        Self {
            events,
            span: self.span + other.span,
        }
    }

    /// Overlay `other` on top of `self` from beat zero. Notes with equal or overlapping
    /// onsets simply coexist; concurrency is resolved by the sound source at render time.
    pub fn parallel(&self, other: &Self) -> Self {
        let mut events = self.events.clone();
        events.extend(other.events.iter().cloned());
        Self {
            events,
            span: self.span.max(other.span),
        }
    }

    pub fn repeat(&self, times: u32) -> Self {
        let mut events = Vec::new();
        for index in 0..times {
            let offset = self.span * Beat::from_integer(index as i64);
            events.extend(self.events.iter().map(|event| NoteEvent {
                start: event.start + offset,
                ..event.clone()
            }));
        }
        Self {
            events,
            span: self.span * Beat::from_integer(times as i64),
        }
    }

    pub fn transpose(&self, semitones: i32) -> Self {
        Self {
            events: self
                .events
                .iter()
                .map(|event| NoteEvent {
                    pitch: event.pitch + semitones,
                    ..event.clone()
                })
                .collect(),
            span: self.span,
        }
    }

    pub fn stretch(&self, factor: Beat) -> Self {
        Self {
            events: self
                .events
                .iter()
                .map(|event| NoteEvent {
                    start: event.start * factor,
                    duration: event.duration * factor,
                    ..event.clone()
                })
                .collect(),
            span: self.span * factor,
        }
    }

    /// Shape note velocities across the pattern: notes at the first onset get `from`, notes
    /// at the last onset get `to`, and notes in between interpolate by onset time. Notes
    /// sharing an onset (chords) receive the same velocity.
    pub fn velocity_ramp(&self, from: i32, to: i32) -> Self {
        let Some(first_onset) = self.events.iter().map(|event| event.start).min() else {
            return self.clone();
        };
        let last_onset = self
            .events
            .iter()
            .map(|event| event.start)
            .max()
            .unwrap_or(first_onset);
        let events = self
            .events
            .iter()
            .map(|event| {
                let fraction = if last_onset > first_onset {
                    let offset = event.start - first_onset;
                    let range = last_onset - first_onset;
                    *offset.numer() as f64
                        / *offset.denom() as f64
                        / (*range.numer() as f64 / *range.denom() as f64)
                } else {
                    0.0
                };
                let velocity = (from as f64 + (to - from) as f64 * fraction).round() as i32;
                NoteEvent {
                    velocity: velocity.clamp(1, 127),
                    ..event.clone()
                }
            })
            .collect();
        Self {
            events,
            span: self.span,
        }
    }

    /// Symbolic echo: copy every note at `start + i * delay` with fading velocity.
    pub fn echo(&self, delay: Beat, decay: f64, times: u32) -> Self {
        let mut events = self.events.clone();
        let mut span = self.span;
        for event in &self.events {
            for index in 1..=times {
                let velocity = ((event.velocity as f64) * decay.powi(index as i32)).round() as i32;
                if velocity <= 0 {
                    continue;
                }
                let start = event.start + delay * Beat::from_integer(index as i64);
                let echo = NoteEvent {
                    start,
                    velocity: velocity.min(127),
                    ..event.clone()
                };
                span = span.max(echo.end());
                events.push(echo);
            }
        }
        Self { events, span }
    }
}

// ---------------------------------------------------------------------------
// Timeline clips
// ---------------------------------------------------------------------------

/// A MIDI clip placed on a track: `at` and `length` are timeline beats, while the notes
/// inside `pattern` are local to the clip start. During rendering, only note onsets inside
/// `[0, length)` sound; note-offs are clamped to the clip end. Release tails may ring past it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiClip {
    pub at: Beat,
    pub length: Beat,
    pub pattern: Pattern,
}

impl Custom for MidiClip {}

impl MidiClip {
    pub fn end(&self) -> Beat {
        self.at + self.length
    }
}

/// An audio clip placed on a track. Unlike MIDI clips, every time value here is in
/// **seconds**: `at_seconds` on the track timeline, `length_seconds` on the timeline, and
/// `offset_seconds` into the WAV asset. Audio is not warped when the session tempo changes.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioClip {
    pub at_seconds: f64,
    pub length_seconds: f64,
    pub source: String,
    pub offset_seconds: f64,
    pub gain: f64,
}

impl Custom for AudioClip {}

impl AudioClip {
    pub fn end_seconds(&self) -> f64 {
        self.at_seconds + self.length_seconds
    }
}

// ---------------------------------------------------------------------------
// Sound sources (MIDI tracks) and audio effects
// ---------------------------------------------------------------------------

/// Parameters of the SoundFont 2 offline renderer (backed by `rustysynth`).
#[derive(Clone, Debug, PartialEq)]
pub struct SoundFontSource {
    pub path: String,
    pub bank: i32,
    pub program: i32,
    pub gain: f64,
}

/// Where a MIDI track gets its audio from. SoundFont is implemented today; VST/CLAP hosts
/// will plug in here as additional variants without changing scores or clips.
#[derive(Clone, Debug, PartialEq)]
pub enum SoundSource {
    SoundFont(SoundFontSource),
}

impl Custom for SoundSource {}

impl SoundSource {
    pub fn summary(&self) -> String {
        match self {
            Self::SoundFont(source) => format!(
                "soundfont(\"{}\", bank {}, program {}, gain {:.2})",
                source.path, source.bank, source.program, source.gain
            ),
        }
    }
}

/// Audio-rate effects (the "shader" layer). Each variant is built on a `fundsp` audio unit.
#[derive(Clone, Debug, PartialEq)]
pub enum AudioEffect {
    Delay {
        time: f64,
        feedback: f64,
        mix: f64,
    },
    Reverb {
        room_size: f64,
        decay: f64,
        damping: f64,
        mix: f64,
    },
    Lowpass {
        cutoff: f64,
        q: f64,
    },
    Highpass {
        cutoff: f64,
        q: f64,
    },
    Bell {
        frequency: f64,
        q: f64,
        gain_db: f64,
    },
    LowShelf {
        frequency: f64,
        q: f64,
        gain_db: f64,
    },
    HighShelf {
        frequency: f64,
        q: f64,
        gain_db: f64,
    },
    Saturate {
        drive: f64,
        mix: f64,
    },
    Chorus {
        rate: f64,
        depth: f64,
        mix: f64,
    },
    Gain {
        gain_db: f64,
    },
    Limiter {
        attack: f64,
        release: f64,
    },
}

impl Custom for AudioEffect {}

impl AudioEffect {
    pub fn summary(&self) -> String {
        match self {
            Self::Delay {
                time,
                feedback,
                mix,
            } => format!("delay(time={time:.3}s, feedback={feedback:.2}, mix={mix:.2})"),
            Self::Reverb {
                room_size,
                decay,
                damping,
                mix,
            } => format!(
                "reverb(room={room_size:.1}m, decay={decay:.2}s, damping={damping:.2}, mix={mix:.2})"
            ),
            Self::Lowpass { cutoff, q } => format!("lowpass(cutoff={cutoff:.0}Hz, q={q:.2})"),
            Self::Highpass { cutoff, q } => format!("highpass(cutoff={cutoff:.0}Hz, q={q:.2})"),
            Self::Bell {
                frequency,
                q,
                gain_db,
            } => format!("bell(freq={frequency:.0}Hz, q={q:.2}, gain={gain_db:+.1}dB)"),
            Self::LowShelf {
                frequency,
                q,
                gain_db,
            } => format!("low-shelf(freq={frequency:.0}Hz, q={q:.2}, gain={gain_db:+.1}dB)"),
            Self::HighShelf {
                frequency,
                q,
                gain_db,
            } => format!("high-shelf(freq={frequency:.0}Hz, q={q:.2}, gain={gain_db:+.1}dB)"),
            Self::Saturate { drive, mix } => {
                format!("saturate(drive={drive:.2}, mix={mix:.2})")
            }
            Self::Chorus { rate, depth, mix } => {
                format!("chorus(rate={rate:.2}Hz, depth={:.1}ms, mix={mix:.2})", depth * 1000.0)
            }
            Self::Gain { gain_db } => format!("gain({gain_db:+.1}dB)"),
            Self::Limiter { attack, release } => {
                format!(
                    "limiter(attack={:.1}ms, release={:.0}ms)",
                    attack * 1000.0,
                    release * 1000.0
                )
            }
        }
    }

    /// Conservative estimate of audio this effect can ring for after its input stops.
    pub fn tail_seconds(&self) -> f64 {
        match self {
            Self::Delay { time, feedback, .. } => {
                let repeats = if *feedback <= 0.001 {
                    1.0
                } else {
                    (0.001_f64.ln() / feedback.ln()).ceil().clamp(1.0, 24.0)
                };
                time * repeats
            }
            Self::Reverb { decay, .. } => decay + 0.5,
            Self::Lowpass { .. }
            | Self::Highpass { .. }
            | Self::Bell { .. }
            | Self::LowShelf { .. }
            | Self::HighShelf { .. }
            | Self::Saturate { .. }
            | Self::Chorus { .. }
            | Self::Gain { .. } => 0.05,
            Self::Limiter { attack, .. } => attack + 0.05,
        }
    }
}

// ---------------------------------------------------------------------------
// DAW routing structure
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum TrackKind {
    Midi {
        source: SoundSource,
        clips: Vec<MidiClip>,
    },
    Audio {
        clips: Vec<AudioClip>,
    },
}

/// A track holding a linear, non-overlapping list of clips and routed to one bus.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub name: String,
    pub kind: TrackKind,
    pub bus: String,
    pub fx: Vec<AudioEffect>,
    pub gain: f64,
    pub pan: f64,
}

impl Custom for Track {}

impl Track {
    pub fn clips_len(&self) -> usize {
        match &self.kind {
            TrackKind::Midi { clips, .. } => clips.len(),
            TrackKind::Audio { clips } => clips.len(),
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match &self.kind {
            TrackKind::Midi { .. } => "midi",
            TrackKind::Audio { .. } => "audio",
        }
    }
}

/// A named group bus. Tracks and child buses route into it; its output goes to `parent`
/// (`"master"` or another bus).
#[derive(Clone, Debug, PartialEq)]
pub struct Bus {
    pub name: String,
    pub parent: String,
    pub fx: Vec<AudioEffect>,
    pub gain: f64,
    pub pan: f64,
}

impl Custom for Bus {}

/// A complete arrangement: tempo, master-bus effects, named buses, and tracks.
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub tempo: f64,
    pub master_fx: Vec<AudioEffect>,
    pub buses: Vec<Bus>,
    pub tracks: Vec<Track>,
}

impl Custom for Session {}

/// Convert exact beats to seconds at a constant tempo (beats per minute, beat = quarter note).
pub fn beat_to_seconds(beat: Beat, bpm: f64) -> f64 {
    (*beat.numer() as f64 / *beat.denom() as f64) * 60.0 / bpm
}

pub fn format_beat(beat: Beat) -> String {
    if *beat.denom() == 1 {
        beat.numer().to_string()
    } else {
        format!("{}/{}", beat.numer(), beat.denom())
    }
}

/// Parse a MIDI number (`60`) or a note name (`c4`, `f#3`, `bb2`) into a MIDI note.
pub fn parse_pitch_text(text: &str) -> Result<i32, String> {
    let trimmed = text.trim();
    if let Ok(number) = trimmed.parse::<i32>() {
        if (0..=127).contains(&number) {
            return Ok(number);
        }
        return Err(format!("MIDI pitch {number} is outside 0..=127"));
    }

    let mut chars = trimmed.chars().peekable();
    let letter = chars
        .next()
        .ok_or_else(|| "empty pitch name".to_string())?
        .to_ascii_lowercase();
    let mut semitone = match letter {
        'c' => 0,
        'd' => 2,
        'e' => 4,
        'f' => 5,
        'g' => 7,
        'a' => 9,
        'b' => 11,
        _ => {
            return Err(format!(
                "invalid pitch `{trimmed}`: expected a MIDI number or a name like c4, f#3, bb2"
            ))
        }
    };

    while let Some(&next) = chars.peek() {
        match next {
            '#' | 's' | '♯' => {
                semitone += 1;
                chars.next();
            }
            'b' | 'f' | '♭' => {
                semitone -= 1;
                chars.next();
            }
            _ => break,
        }
    }

    let octave_text: String = chars.collect();
    let octave: i32 = octave_text
        .parse()
        .map_err(|_| format!("invalid octave in pitch `{trimmed}`"))?;
    let midi = (octave + 1) * 12 + semitone;
    if !(0..=127).contains(&midi) {
        return Err(format!(
            "pitch `{trimmed}` maps to MIDI {midi}, outside 0..=127"
        ));
    }
    Ok(midi)
}

/// Names used for tracks and buses: non-empty, no control characters, not `master`.
pub fn validate_bus_or_track_name(name: &str, what: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err(format!("{what} name must not be empty"));
    }
    if name.chars().any(|character| character.is_control()) {
        return Err(format!(
            "{what} name `{name}` must not contain control characters"
        ));
    }
    if what == "bus" && name == MASTER_BUS {
        return Err(format!(
            "`{MASTER_BUS}` is the implicit master bus and cannot be declared as a bus"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(numerator: i64, denominator: i64) -> Beat {
        Beat::new(numerator, denominator)
    }

    #[test]
    fn parses_note_names_and_midi_numbers() {
        assert_eq!(parse_pitch_text("c4").unwrap(), 60);
        assert_eq!(parse_pitch_text("a4").unwrap(), 69);
        assert_eq!(parse_pitch_text("f#3").unwrap(), 54);
        assert_eq!(parse_pitch_text("bb2").unwrap(), 46);
        assert_eq!(parse_pitch_text("69").unwrap(), 69);
        assert!(parse_pitch_text("x4").is_err());
        assert!(parse_pitch_text("c99").is_err());
    }

    #[test]
    fn seq_shifts_and_stretches_the_span() {
        let a = Pattern::note(60, b(1, 2), 90);
        let c = Pattern::note(62, b(1, 4), 90);
        let phrase = a.seq(&c);
        assert_eq!(phrase.span, b(3, 4));
        assert_eq!(phrase.events[0].start, b(0, 1));
        assert_eq!(phrase.events[1].start, b(1, 2));
    }

    #[test]
    fn parallel_allows_concurrent_notes_with_different_durations() {
        let chord = Pattern::note(60, b(1, 1), 90).parallel(&Pattern::note(64, b(1, 2), 90));
        let tail = chord.parallel(&Pattern::note(67, b(1, 2), 80));
        assert_eq!(tail.events.len(), 3);
        assert_eq!(tail.events[0].start, b(0, 1));
        assert_eq!(tail.events[1].start, b(0, 1));
        assert_eq!(tail.events[2].start, b(0, 1));
        assert_eq!(tail.span, b(1, 1));
    }

    #[test]
    fn echo_extends_span_and_decays_velocity() {
        let motif = Pattern::note(60, b(1, 2), 100);
        let echoed = motif.echo(b(1, 4), 0.5, 2);
        assert_eq!(echoed.events.len(), 3);
        assert_eq!(echoed.events[1].start, b(1, 4));
        assert_eq!(echoed.events[1].velocity, 50);
        assert_eq!(echoed.events[2].velocity, 25);
        assert_eq!(echoed.span, b(1, 1));
    }

    #[test]
    fn stretching_scales_events_and_span() {
        let motif = Pattern::note(60, b(1, 2), 100);
        let stretched = motif.stretch(b(2, 1));
        assert_eq!(stretched.span, b(1, 1));
        assert_eq!(stretched.events[0].duration, b(1, 1));
    }

    #[test]
    fn velocity_ramp_interpolates_by_onset_and_keeps_chords_together() {
        let notes = Pattern::note(60, b(1, 1), 90)
            .seq(&Pattern::note(64, b(1, 1), 90))
            .seq(&Pattern::note(67, b(1, 1), 90));
        let ramped = notes.velocity_ramp(60, 100);
        assert_eq!(ramped.events[0].velocity, 60);
        assert_eq!(ramped.events[1].velocity, 80);
        assert_eq!(ramped.events[2].velocity, 100);
        assert_eq!(ramped.span, b(3, 1));

        // A chord's simultaneous notes share the same onset and therefore the same velocity.
        let chord = Pattern::note(60, b(1, 1), 90).parallel(&Pattern::note(64, b(1, 1), 90));
        let ramped = chord.velocity_ramp(70, 110);
        assert_eq!(ramped.events[0].velocity, 70);
        assert_eq!(ramped.events[1].velocity, 70);

        // Empty patterns stay empty; targets are clamped to valid MIDI velocity.
        assert!(Pattern::empty().velocity_ramp(50, 80).events.is_empty());
        let soft = Pattern::note(60, b(1, 1), 90).velocity_ramp(0, 200);
        assert_eq!(soft.events[0].velocity, 1);
    }

    #[test]
    fn master_name_is_reserved_for_buses() {
        assert!(validate_bus_or_track_name("master", "bus").is_err());
        assert!(validate_bus_or_track_name("lead", "bus").is_ok());
        assert!(validate_bus_or_track_name("", "track").is_err());
    }
}
