//! Parameter event lanes: ordinary data evaluated during offline rendering.
//!
//! A lane is built from validated `ParamEvent`s and interpolates step/ramp events on the
//! session beat timeline. No `Signal` type or hidden state is involved: Scheme code
//! computes the event lists, and the engine only evaluates the resulting data.

use crate::music::{Beat, ParamEvent, ParamEventKind};

#[derive(Clone, Debug)]
pub struct ParamLane {
    events: Vec<ParamLaneEvent>,
}

#[derive(Clone, Debug)]
pub enum ParamLaneEvent {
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

pub fn beat_as_f64(beat: Beat) -> f64 {
    *beat.numer() as f64 / *beat.denom() as f64
}

impl ParamLaneEvent {
    fn from_event(event: &ParamEvent) -> Self {
        match &event.kind {
            ParamEventKind::Step { at, value } => Self::Step {
                at: *at,
                value: *value,
            },
            ParamEventKind::Ramp {
                start,
                end,
                from,
                to,
            } => Self::Ramp {
                start: *start,
                end: *end,
                from: *from,
                to: *to,
            },
        }
    }
}

impl ParamLane {
    pub fn from_events(events: &[ParamEvent]) -> Self {
        Self {
            events: events.iter().map(ParamLaneEvent::from_event).collect(),
        }
    }

    /// Evaluate the lane at `beat`, falling back to `base` before the first event.
    pub fn value_at_beat(&self, beat: f64, base: f64) -> f64 {
        let mut value = base;
        for event in &self.events {
            match event {
                ParamLaneEvent::Step { at, value: next } => {
                    if beat < beat_as_f64(*at) {
                        break;
                    }
                    value = *next;
                }
                ParamLaneEvent::Ramp {
                    start,
                    end,
                    from,
                    to,
                } => {
                    let start = beat_as_f64(*start);
                    let end = beat_as_f64(*end);
                    if beat < start {
                        break;
                    }
                    if beat < end {
                        let fraction = (beat - start) / (end - start);
                        return from + (to - from) * fraction;
                    }
                    value = *to;
                }
            }
        }
        value
    }

    /// Evaluate the lane at a render frame on the session timeline.
    pub fn value_at_frame(&self, frame: usize, tempo: f64, sample_rate: u32, base: f64) -> f64 {
        let beat = frame as f64 * tempo / (60.0 * sample_rate as f64);
        self.value_at_beat(beat, base)
    }
}
