use steel::rerrs::ErrorKind;
use steel::rvals::{FromSteelVal, SteelVal};
use steel::steel_vm::engine::Engine;
use steel::steel_vm::register_fn::RegisterFn;

use crate::music::{
    validate_bus_or_track_name, AudioClip, Bus, MidiClip, Session, SoundSource, Track, TrackKind,
};

use super::automation::parse_automation;
use super::convert::{
    fail, finite_number, in_range, list_items, located, string_from_steel, with_context,
    SteelResult,
};
use super::effect::parse_effects;

fn parse_strip(gain: SteelVal, pan: SteelVal, context: &str) -> SteelResult<(f64, f64)> {
    let gain = in_range(
        finite_number(gain, context)?,
        0.0,
        2.0,
        &format!("{context} gain"),
    )?;
    let pan = in_range(
        finite_number(pan, context)?,
        -1.0,
        1.0,
        &format!("{context} pan"),
    )?;
    Ok((gain, pan))
}

fn checked_name(value: SteelVal, what: &str, function: &str) -> SteelResult<String> {
    let name = string_from_steel(&value, &format!("{function} {what} name"))?;
    validate_bus_or_track_name(&name, what).map_err(|message| fail(ErrorKind::Generic, message))?;
    Ok(name)
}

#[allow(clippy::too_many_arguments)]
fn prim_midi_track(
    origin: SteelVal,
    name: SteelVal,
    sound_source: SoundSource,
    clips: SteelVal,
    bus: SteelVal,
    fx: SteelVal,
    gain: SteelVal,
    pan: SteelVal,
) -> SteelResult<Track> {
    located(&origin, |source| {
        let name = checked_name(name, "track", "midi-track")?;
        let bus = string_from_steel(&bus, "midi-track bus")?;
        validate_bus_or_track_name(&bus, "route")
            .map_err(|message| fail(ErrorKind::Generic, format!("midi-track: {message}")))?;
        let mut parsed_clips = Vec::new();
        for item in list_items(&clips, "midi-track clips")? {
            parsed_clips.push(
                MidiClip::from_steelval(&item)
                    .map_err(|error| with_context(error, "midi-track clips"))?,
            );
        }
        let fx = parse_effects(&fx, "midi-track fx")?;
        let (gain, pan) = parse_strip(gain, pan, &format!("midi-track `{name}`"))?;
        Ok(Track {
            name,
            kind: TrackKind::Midi {
                source: sound_source,
                clips: parsed_clips,
            },
            bus,
            fx,
            gain,
            pan,
            source: source.clone(),
        })
    })
}

fn prim_audio_track(
    origin: SteelVal,
    name: SteelVal,
    clips: SteelVal,
    bus: SteelVal,
    fx: SteelVal,
    gain: SteelVal,
    pan: SteelVal,
) -> SteelResult<Track> {
    located(&origin, |source| {
        let name = checked_name(name, "track", "audio-track")?;
        let bus = string_from_steel(&bus, "audio-track bus")?;
        validate_bus_or_track_name(&bus, "route")
            .map_err(|message| fail(ErrorKind::Generic, format!("audio-track: {message}")))?;
        let mut parsed_clips = Vec::new();
        for item in list_items(&clips, "audio-track clips")? {
            parsed_clips.push(
                AudioClip::from_steelval(&item)
                    .map_err(|error| with_context(error, "audio-track clips"))?,
            );
        }
        let fx = parse_effects(&fx, "audio-track fx")?;
        let (gain, pan) = parse_strip(gain, pan, &format!("audio-track `{name}`"))?;
        Ok(Track {
            name,
            kind: TrackKind::Audio {
                clips: parsed_clips,
            },
            bus,
            fx,
            gain,
            pan,
            source: source.clone(),
        })
    })
}

fn prim_bus(
    origin: SteelVal,
    name: SteelVal,
    parent: SteelVal,
    fx: SteelVal,
    gain: SteelVal,
    pan: SteelVal,
) -> SteelResult<Bus> {
    located(&origin, |source| {
        let name = checked_name(name, "bus", "bus")?;
        let parent = string_from_steel(&parent, "bus parent")?;
        validate_bus_or_track_name(&parent, "route")
            .map_err(|message| fail(ErrorKind::Generic, format!("bus: {message}")))?;
        let fx = parse_effects(&fx, "bus fx")?;
        let (gain, pan) = parse_strip(gain, pan, &format!("bus `{name}`"))?;
        Ok(Bus {
            name,
            parent,
            fx,
            gain,
            pan,
            source: source.clone(),
        })
    })
}

fn prim_session(
    origin: SteelVal,
    tempo: SteelVal,
    master_fx: SteelVal,
    buses: SteelVal,
    tracks: SteelVal,
    automation: SteelVal,
) -> SteelResult<Session> {
    located(&origin, |source| {
        let tempo = in_range(
            finite_number(tempo, "session tempo")?,
            20.0,
            400.0,
            "session tempo (BPM)",
        )?;
        let master_fx = parse_effects(&master_fx, "session master fx")?;
        let mut parsed_buses = Vec::new();
        for item in list_items(&buses, "session buses")? {
            parsed_buses.push(
                Bus::from_steelval(&item).map_err(|error| with_context(error, "session buses"))?,
            );
        }
        let mut parsed_tracks = Vec::new();
        for item in list_items(&tracks, "session tracks")? {
            parsed_tracks.push(
                Track::from_steelval(&item)
                    .map_err(|error| with_context(error, "session tracks"))?,
            );
        }
        let automation = parse_automation(&automation, "session automation")?;
        Ok(Session {
            tempo,
            master_fx,
            buses: parsed_buses,
            tracks: parsed_tracks,
            automation,
            source: source.clone(),
        })
    })
}

pub(super) fn register(engine: &mut Engine) {
    engine.register_fn("%midi-track", prim_midi_track);
    engine.register_fn("%audio-track", prim_audio_track);
    engine.register_fn("%bus", prim_bus);
    engine.register_fn("%session", prim_session);
}
