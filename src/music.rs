//! DAW-shaped music values shared by the Scheme primitives, the validator, and the renderer.
//!
//! The model is a small offline DAW:
//!
//! ```text
//! Session { tempo, master_fx, buses, tracks, automation }
//!   Track { name, kind: Midi { source, clips } | Audio { clips }, bus, fx, gain, pan }
//!     MidiClip  { at_beats, length_beats, pattern: Pattern }  // notes + control events
//!     AudioClip { at_seconds, length_seconds, source wav, offset_seconds, gain } // real seconds
//!   Bus { name, parent, fx, gain, pan }
//! Pattern { events: [NoteEvent], controls: [ControlEvent], span }
//! ```
//!
//! MIDI time is kept in exact rational beats; audio clips use real seconds. Tempo,
//! instruments, audio effects and mixing live in this same value; conversion to samples
//! only happens while inspecting or rendering.
//!
//! Pipeline: Pattern -> (SoundFont or audio clip) -> track FX -> bus FX -> master FX -> WAV.

use num_rational::Rational64;
use steel::rvals::Custom;

use crate::source::SourceLocation;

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

/// A note after clip placement and local-beat conversion, in output sample frames.
/// Shared by the SoundFont and VST3 instrument renderers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimedNote {
    pub start_frame: usize,
    pub end_frame: usize,
    pub pitch: i32,
    pub velocity: i32,
}

/// A MIDI control/expression event in clip-local beats. CC covers sustain/expression/
/// modulation/other controllers; pitch bend is normalized to `-1.0..=1.0` around center.
#[derive(Clone, Debug, PartialEq)]
pub struct ControlEvent {
    pub at: Beat,
    pub kind: ControlEventKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ControlEventKind {
    ControlChange {
        controller: u8,
        value: u8,
    },
    PitchBend {
        amount: f64,
    },
    /// MIDI channel pressure (aftertouch): one 7-bit pressure value for the whole channel.
    ChannelAftertouch {
        pressure: u8,
    },
    /// MIDI polyphonic aftertouch: pressure for one sounding note pitch.
    PolyAftertouch {
        pitch: i32,
        pressure: u8,
    },
    /// VST3 per-note expression, addressed to the most recent active note with `pitch`.
    /// `kind` is the VST3 note-expression type ID (0..5 standard, custom IDs otherwise);
    /// `value` is normalized 0..=1.
    NoteExpression {
        pitch: i32,
        kind: u32,
        value: f64,
    },
}

/// Name used in diagnostics and Scheme-facing records for a VST3 note-expression type ID.
pub fn note_expression_kind_name(kind: u32) -> String {
    match kind {
        0 => "volume".to_string(),
        1 => "pan".to_string(),
        2 => "tuning".to_string(),
        3 => "vibrato".to_string(),
        4 => "expression".to_string(),
        5 => "brightness".to_string(),
        other => format!("custom:{other}"),
    }
}

impl ControlEvent {
    pub fn summary(&self) -> String {
        match &self.kind {
            ControlEventKind::ControlChange { controller, value } => {
                format!("cc {controller}={value} at {}", format_beat(self.at))
            }
            ControlEventKind::PitchBend { amount } => {
                format!("pitch-bend {amount:+.3} at {}", format_beat(self.at))
            }
            ControlEventKind::ChannelAftertouch { pressure } => {
                format!("channel-aftertouch {pressure} at {}", format_beat(self.at))
            }
            ControlEventKind::PolyAftertouch { pitch, pressure } => {
                format!(
                    "poly-aftertouch pitch {pitch}={pressure} at {}",
                    format_beat(self.at)
                )
            }
            ControlEventKind::NoteExpression { pitch, kind, value } => {
                format!(
                    "note-expression pitch {pitch} {}={value:.3} at {}",
                    note_expression_kind_name(*kind),
                    format_beat(self.at)
                )
            }
        }
    }
}

/// A control event after clip placement, on the output sample-frame timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct TimedControl {
    pub frame: usize,
    pub kind: TimedControlKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TimedControlKind {
    ControlChange {
        controller: u8,
        value: u8,
    },
    /// MIDI 14-bit pitch bend value: 0..=16383 with 8192 as center.
    PitchBend {
        value: u16,
    },
    ChannelAftertouch {
        pressure: u8,
    },
    PolyAftertouch {
        pitch: i32,
        pressure: u8,
    },
    NoteExpression {
        pitch: i32,
        kind: u32,
        value: f64,
    },
}

impl TimedControlKind {
    /// Convert a normalized `-1.0..=1.0` pitch bend amount to MIDI 14-bit (center 8192).
    pub fn pitch_bend_from_normalized(amount: f64) -> u16 {
        let normalized = (amount.clamp(-1.0, 1.0) + 1.0) * 0.5;
        (normalized * 16_383.0).round() as u16
    }

    /// Same-frame ordering relative to notes: zero is note-off, one is channel-wide
    /// controls (CC/pitch bend/channel aftertouch), two is note-on, three is note-targeted
    /// controls (poly aftertouch and VST note expression).
    pub fn schedule_order(&self) -> u8 {
        match self {
            Self::ControlChange { .. }
            | Self::PitchBend { .. }
            | Self::ChannelAftertouch { .. } => 1,
            Self::PolyAftertouch { .. } | Self::NoteExpression { .. } => 3,
        }
    }
}

/// A polyphonic symbolic phrase in clip-local beats: notes can start at the same time
/// and can overlap one another, and control events share the same beat-local timeline.
/// Pattern transformations live in the Scheme standard library; this is the plain data
/// value that those libraries produce and the renderer consumes.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Pattern {
    pub events: Vec<NoteEvent>,
    pub controls: Vec<ControlEvent>,
    pub span: Beat,
}

impl Custom for Pattern {}

impl Pattern {
    pub fn empty() -> Self {
        Self {
            events: Vec::new(),
            controls: Vec::new(),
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
            controls: Vec::new(),
            span: duration,
        }
    }
}

// ---------------------------------------------------------------------------
// Timeline clips
// ---------------------------------------------------------------------------

/// A MIDI clip placed on a track: `at` and `length` are timeline beats, while the notes
/// inside `pattern` are local to the clip start. During rendering, only note onsets inside
/// `[0, length)` sound; note-offs are clamped to the clip end. Release tails may ring past it.
#[derive(Clone, Debug, PartialEq)]
pub struct MidiClip {
    pub at: Beat,
    pub length: Beat,
    pub pattern: Pattern,
    pub source: Option<SourceLocation>,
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
    /// Where the clip was defined in Scheme source (for diagnostics, not audio routing).
    pub source_location: Option<SourceLocation>,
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
    pub source: Option<SourceLocation>,
}

/// How a VST parameter is addressed. IDs are the stable addresses; names are a
/// convenience that must resolve to exactly one parameter. Values are normalized 0..=1.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum VstParamRef {
    Id(u32),
    Name(String),
}

impl VstParamRef {
    pub fn summary(&self) -> String {
        match self {
            Self::Id(id) => format!("id {id}"),
            Self::Name(name) => format!("\"{name}\""),
        }
    }
}

/// Initial source-level parameter override applied after any preset/state is loaded.
#[derive(Clone, Debug, PartialEq)]
pub struct VstParamAssignment {
    pub param: VstParamRef,
    pub value: f64,
}

/// Parameters of a VST3 instrument source. `path` is resolved relative to the project root
/// (absolute paths are used as-is); `preset` references a `.vstpreset` or host preset JSON
/// asset relative to the project root. Source parameter overrides are applied after the preset.
#[derive(Clone, Debug, PartialEq)]
pub struct VstSource {
    pub path: String,
    pub preset: Option<String>,
    pub params: Vec<VstParamAssignment>,
    pub source: Option<SourceLocation>,
}

/// Where a MIDI track gets its audio from: a SoundFont or a VST3 instrument.
#[derive(Clone, Debug, PartialEq)]
pub enum SoundSource {
    SoundFont(SoundFontSource),
    Vst(VstSource),
}

impl Custom for SoundSource {}

impl SoundSource {
    pub fn summary(&self) -> String {
        match self {
            Self::SoundFont(source) => format!(
                "soundfont(\"{}\", bank {}, program {}, gain {:.2})",
                source.path, source.bank, source.program, source.gain
            ),
            Self::Vst(source) => {
                let mut details = Vec::new();
                if let Some(preset) = &source.preset {
                    details.push(format!("preset \"{preset}\""));
                }
                if !source.params.is_empty() {
                    details.push(format!("{} param override(s)", source.params.len()));
                }
                if details.is_empty() {
                    format!("vst(\"{}\")", source.path)
                } else {
                    format!("vst(\"{}\", {})", source.path, details.join(", "))
                }
            }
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

/// Metadata for one built-in effect parameter, used for validation and automation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectParameterSpec {
    pub name: &'static str,
    pub min: f64,
    pub max: f64,
    pub automatable: bool,
}

const fn param(name: &'static str, min: f64, max: f64, automatable: bool) -> EffectParameterSpec {
    EffectParameterSpec {
        name,
        min,
        max,
        automatable,
    }
}

const DELAY_PARAMS: &[EffectParameterSpec] = &[
    param("time", 0.001, 5.0, true),
    param("feedback", 0.0, 0.95, true),
    param("mix", 0.0, 1.0, true),
];
const REVERB_PARAMS: &[EffectParameterSpec] = &[
    param("room-size", 5.0, 50.0, true),
    param("decay", 0.05, 15.0, true),
    param("damping", 0.0, 1.0, true),
    param("mix", 0.0, 1.0, true),
];
const FILTER_PARAMS: &[EffectParameterSpec] = &[
    param("cutoff", 20.0, 20_000.0, true),
    param("q", 0.1, 20.0, true),
];
const EQ_PARAMS: &[EffectParameterSpec] = &[
    param("frequency", 20.0, 20_000.0, true),
    param("q", 0.1, 20.0, true),
    param("gain-db", -24.0, 24.0, true),
];
const SATURATE_PARAMS: &[EffectParameterSpec] = &[
    param("drive", 1.0, 10.0, true),
    param("mix", 0.0, 1.0, true),
];
const CHORUS_PARAMS: &[EffectParameterSpec] = &[
    param("rate", 0.05, 5.0, true),
    param("depth", 0.001, 0.05, true),
    param("mix", 0.0, 1.0, true),
];
const GAIN_PARAMS: &[EffectParameterSpec] = &[param("gain-db", -48.0, 24.0, true)];
const LIMITER_PARAMS: &[EffectParameterSpec] = &[
    param("attack", 0.001, 0.5, true),
    param("release", 0.01, 5.0, true),
];

#[derive(Clone, Debug, PartialEq)]
pub enum EffectParameterError {
    NonFinite {
        parameter: &'static str,
        value: f64,
    },
    OutOfRange {
        parameter: &'static str,
        value: f64,
        min: f64,
        max: f64,
    },
}

impl std::fmt::Display for EffectParameterError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NonFinite { parameter, value } => {
                write!(
                    formatter,
                    "parameter `{parameter}` must be finite, got {value}"
                )
            }
            Self::OutOfRange {
                parameter,
                value,
                min,
                max,
            } => write!(
                formatter,
                "parameter `{parameter}` must be in {min}..={max}, got {value}"
            ),
        }
    }
}

impl std::error::Error for EffectParameterError {}

impl AudioEffect {
    pub fn parameter_specs(&self) -> &'static [EffectParameterSpec] {
        match self {
            Self::Delay { .. } => DELAY_PARAMS,
            Self::Reverb { .. } => REVERB_PARAMS,
            Self::Lowpass { .. } | Self::Highpass { .. } => FILTER_PARAMS,
            Self::Bell { .. } | Self::LowShelf { .. } | Self::HighShelf { .. } => EQ_PARAMS,
            Self::Saturate { .. } => SATURATE_PARAMS,
            Self::Chorus { .. } => CHORUS_PARAMS,
            Self::Gain { .. } => GAIN_PARAMS,
            Self::Limiter { .. } => LIMITER_PARAMS,
        }
    }

    pub fn parameter_spec(&self, name: &str) -> Option<&'static EffectParameterSpec> {
        self.parameter_specs().iter().find(|spec| spec.name == name)
    }

    fn parameter_values(&self) -> Vec<f64> {
        match self {
            Self::Delay {
                time,
                feedback,
                mix,
            } => vec![*time, *feedback, *mix],
            Self::Reverb {
                room_size,
                decay,
                damping,
                mix,
            } => vec![*room_size, *decay, *damping, *mix],
            Self::Lowpass { cutoff, q } | Self::Highpass { cutoff, q } => vec![*cutoff, *q],
            Self::Bell {
                frequency,
                q,
                gain_db,
            }
            | Self::LowShelf {
                frequency,
                q,
                gain_db,
            }
            | Self::HighShelf {
                frequency,
                q,
                gain_db,
            } => vec![*frequency, *q, *gain_db],
            Self::Saturate { drive, mix } => vec![*drive, *mix],
            Self::Chorus { rate, depth, mix } => vec![*rate, *depth, *mix],
            Self::Gain { gain_db } => vec![*gain_db],
            Self::Limiter { attack, release } => vec![*attack, *release],
        }
    }

    pub fn validate_parameters(&self) -> Result<(), EffectParameterError> {
        let specs = self.parameter_specs();
        let values = self.parameter_values();
        debug_assert_eq!(specs.len(), values.len());
        for (spec, value) in specs.iter().zip(values) {
            if !value.is_finite() {
                return Err(EffectParameterError::NonFinite {
                    parameter: spec.name,
                    value,
                });
            }
            if value < spec.min || value > spec.max {
                return Err(EffectParameterError::OutOfRange {
                    parameter: spec.name,
                    value,
                    min: spec.min,
                    max: spec.max,
                });
            }
        }
        Ok(())
    }

    pub fn filter_frequency(&self) -> Option<f64> {
        match self {
            Self::Lowpass { cutoff, .. } | Self::Highpass { cutoff, .. } => Some(*cutoff),
            Self::Bell { frequency, .. }
            | Self::LowShelf { frequency, .. }
            | Self::HighShelf { frequency, .. } => Some(*frequency),
            _ => None,
        }
    }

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
            // The automated limiter can use up to the maximum supported lookahead even
            // when the static attack value is shorter; extra padding is trimmed later.
            Self::Limiter { attack, .. } => attack.max(0.5) + 0.05,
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
    pub source: Option<SourceLocation>,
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
    pub source: Option<SourceLocation>,
}

impl Custom for Bus {}

/// A parameter that automation events can target: track/bus gain/pan and built-in
/// effect parameters addressed by chain index and stable parameter name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ParamTarget {
    TrackGain(String),
    TrackPan(String),
    BusGain(String),
    BusPan(String),
    TrackFx {
        name: String,
        index: usize,
        param: String,
    },
    BusFx {
        name: String,
        index: usize,
        param: String,
    },
    MasterFx {
        index: usize,
        param: String,
    },
    TrackSourceParam {
        name: String,
        param: VstParamRef,
    },
}

impl ParamTarget {
    /// Fixed range for strip and VST parameters; built-in effect parameters are validated
    /// against the concrete effect instance in the renderer.
    pub fn value_range(&self) -> Option<(f64, f64)> {
        match self {
            Self::TrackGain(_) | Self::BusGain(_) => Some((0.0, 2.0)),
            Self::TrackPan(_) | Self::BusPan(_) => Some((-1.0, 1.0)),
            Self::TrackSourceParam { .. } => Some((0.0, 1.0)),
            Self::TrackFx { .. } | Self::BusFx { .. } | Self::MasterFx { .. } => None,
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Self::TrackGain(name) => format!("track `{name}` gain"),
            Self::TrackPan(name) => format!("track `{name}` pan"),
            Self::BusGain(name) => format!("bus `{name}` gain"),
            Self::BusPan(name) => format!("bus `{name}` pan"),
            Self::TrackFx { name, index, param } => {
                format!("track `{name}` fx[{index}] {param}")
            }
            Self::BusFx { name, index, param } => format!("bus `{name}` fx[{index}] {param}"),
            Self::MasterFx { index, param } => format!("master fx[{index}] {param}"),
            Self::TrackSourceParam { name, param } => {
                format!("track `{name}` source param {}", param.summary())
            }
        }
    }
}

/// One automation event in session beats. A step holds its value from `at` onward; a ramp
/// interpolates linearly from `start` to `end` and holds `to` after `end`.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamEvent {
    pub target: ParamTarget,
    pub kind: ParamEventKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ParamEventKind {
    Step {
        at: Beat,
        value: f64,
    },
    Ramp {
        start: Beat,
        end: Beat,
        from: f64,
        to: f64,
    },
}

impl ParamEvent {
    pub fn start(&self) -> Beat {
        match &self.kind {
            ParamEventKind::Step { at, .. } => *at,
            ParamEventKind::Ramp { start, .. } => *start,
        }
    }

    pub fn end(&self) -> Beat {
        match &self.kind {
            ParamEventKind::Step { at, .. } => *at,
            ParamEventKind::Ramp { end, .. } => *end,
        }
    }

    pub fn summary(&self) -> String {
        match &self.kind {
            ParamEventKind::Step { at, value } => format!(
                "{} step at {} beats = {value:.4}",
                self.target.summary(),
                format_beat(*at)
            ),
            ParamEventKind::Ramp {
                start,
                end,
                from,
                to,
            } => format!(
                "{} ramp {}..{} beats {from:.4} -> {to:.4}",
                self.target.summary(),
                format_beat(*start),
                format_beat(*end)
            ),
        }
    }
}

/// A complete arrangement: tempo, master-bus effects, named buses, tracks, and automation.
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub tempo: f64,
    pub master_fx: Vec<AudioEffect>,
    pub buses: Vec<Bus>,
    pub tracks: Vec<Track>,
    pub automation: Vec<ParamEvent>,
    pub source: Option<SourceLocation>,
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
    fn master_name_is_reserved_for_buses() {
        assert!(validate_bus_or_track_name("master", "bus").is_err());
        assert!(validate_bus_or_track_name("lead", "bus").is_ok());
        assert!(validate_bus_or_track_name("", "track").is_err());
    }

    #[test]
    fn control_event_summaries_are_readable() {
        let cc = ControlEvent {
            at: b(1, 2),
            kind: ControlEventKind::ControlChange {
                controller: 64,
                value: 127,
            },
        };
        assert!(cc.summary().contains("cc 64=127"));
        assert_eq!(TimedControlKind::pitch_bend_from_normalized(0.0), 8_192);
        assert_eq!(TimedControlKind::pitch_bend_from_normalized(-1.0), 0);
        assert_eq!(TimedControlKind::pitch_bend_from_normalized(1.0), 16_383);
        assert_eq!(
            TimedControlKind::ChannelAftertouch { pressure: 1 }.schedule_order(),
            1
        );
        assert_eq!(
            TimedControlKind::PolyAftertouch {
                pitch: 60,
                pressure: 1
            }
            .schedule_order(),
            3
        );
        assert_eq!(
            TimedControlKind::NoteExpression {
                pitch: 60,
                kind: 0,
                value: 0.5
            }
            .schedule_order(),
            3
        );
        assert_eq!(note_expression_kind_name(0), "volume");
        assert_eq!(note_expression_kind_name(100_001), "custom:100001");
    }

    #[test]
    fn effect_parameter_specs_align_with_values_and_validation() {
        let effects = [
            AudioEffect::Delay {
                time: 0.25,
                feedback: 0.4,
                mix: 0.5,
            },
            AudioEffect::Reverb {
                room_size: 20.0,
                decay: 2.0,
                damping: 0.5,
                mix: 0.25,
            },
            AudioEffect::Lowpass {
                cutoff: 1_000.0,
                q: 0.7,
            },
            AudioEffect::Highpass {
                cutoff: 80.0,
                q: 0.7,
            },
            AudioEffect::Bell {
                frequency: 1_000.0,
                q: 1.0,
                gain_db: 3.0,
            },
            AudioEffect::LowShelf {
                frequency: 200.0,
                q: 0.7,
                gain_db: -3.0,
            },
            AudioEffect::HighShelf {
                frequency: 4_000.0,
                q: 0.7,
                gain_db: 3.0,
            },
            AudioEffect::Saturate {
                drive: 2.0,
                mix: 0.3,
            },
            AudioEffect::Chorus {
                rate: 0.5,
                depth: 0.01,
                mix: 0.4,
            },
            AudioEffect::Gain { gain_db: -3.0 },
            AudioEffect::Limiter {
                attack: 0.01,
                release: 0.2,
            },
        ];
        for effect in effects {
            let specs = effect.parameter_specs();
            let values = effect.parameter_values();
            assert_eq!(specs.len(), values.len(), "{}", effect.summary());
            for (spec, value) in specs.iter().zip(values) {
                assert!(
                    (spec.min..=spec.max).contains(&value),
                    "{} parameter {} value {} outside {}..={}",
                    effect.summary(),
                    spec.name,
                    value,
                    spec.min,
                    spec.max
                );
            }
            assert!(effect.validate_parameters().is_ok());
        }

        let nan = AudioEffect::Gain { gain_db: f64::NAN };
        assert!(matches!(
            nan.validate_parameters(),
            Err(EffectParameterError::NonFinite {
                parameter: "gain-db",
                ..
            })
        ));
        let out_of_range = AudioEffect::Reverb {
            room_size: 4.0,
            decay: 1.0,
            damping: 0.5,
            mix: 0.2,
        };
        assert_eq!(
            out_of_range.validate_parameters().unwrap_err().to_string(),
            "parameter `room-size` must be in 5..=50, got 4"
        );
        assert_eq!(
            AudioEffect::Lowpass {
                cutoff: 1_000.0,
                q: 0.7
            }
            .filter_frequency(),
            Some(1_000.0)
        );
        assert_eq!(AudioEffect::Gain { gain_db: 0.0 }.filter_frequency(), None);
    }
}
