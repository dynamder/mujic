use steel::rerrs::ErrorKind;
use steel::rvals::SteelVal;
use steel::steel_vm::engine::Engine;
use steel::steel_vm::register_fn::RegisterFn;

use crate::music::{SoundFontSource, SoundSource, VstParamAssignment, VstParamRef, VstSource};

use super::convert::{
    fail, finite_number, in_range, int_from_steel, list_items, located, string_from_steel,
    SteelResult,
};

fn prim_soundfont(
    origin: SteelVal,
    path: SteelVal,
    bank: SteelVal,
    program: SteelVal,
    gain: SteelVal,
) -> SteelResult<SoundSource> {
    located(&origin, |source| {
        let path = string_from_steel(&path, "soundfont path")?;
        if path.trim().is_empty() {
            return Err(fail(
                ErrorKind::Generic,
                "soundfont: path must not be empty",
            ));
        }
        let bank = int_from_steel(&bank, "soundfont bank")?;
        if !(0..=128).contains(&bank) {
            return Err(fail(
                ErrorKind::Generic,
                format!("soundfont: bank must be in 0..=128, got {bank}"),
            ));
        }
        let program = int_from_steel(&program, "soundfont program")?;
        if !(0..=127).contains(&program) {
            return Err(fail(
                ErrorKind::Generic,
                format!("soundfont: program must be in 0..=127, got {program}"),
            ));
        }
        let gain = in_range(
            finite_number(gain, "soundfont gain")?,
            0.0,
            2.0,
            "soundfont gain",
        )?;
        Ok(SoundSource::SoundFont(SoundFontSource {
            path,
            bank: bank as i32,
            program: program as i32,
            gain,
            source: source.clone(),
        }))
    })
}

/// A VST parameter reference is a non-negative integer ID or a non-empty name.
pub(super) fn parse_vst_param_ref(value: &SteelVal, context: &str) -> SteelResult<VstParamRef> {
    match value {
        SteelVal::SymbolV(_) | SteelVal::StringV(_) => {
            let name = string_from_steel(value, context)?;
            if name.trim().is_empty() {
                return Err(fail(
                    ErrorKind::Generic,
                    format!("{context}: VST parameter name must not be empty"),
                ));
            }
            Ok(VstParamRef::Name(name))
        }
        _ => {
            let id = int_from_steel(value, &format!("{context} (parameter id or name)"))?;
            if id < 0 {
                return Err(fail(
                    ErrorKind::Generic,
                    format!("{context}: VST parameter id must not be negative, got {id}"),
                ));
            }
            let id = u32::try_from(id).map_err(|_| {
                fail(
                    ErrorKind::Generic,
                    format!("{context}: VST parameter id {id} is too large"),
                )
            })?;
            Ok(VstParamRef::Id(id))
        }
    }
}

/// `(%vst source path options)` where options are `(preset path)` and
/// `(param id-or-name value)`.
fn prim_vst(origin: SteelVal, path: SteelVal, options: SteelVal) -> SteelResult<SoundSource> {
    located(&origin, |source| {
        let path = string_from_steel(&path, "vst path")?;
        if path.trim().is_empty() {
            return Err(fail(
                ErrorKind::Generic,
                "vst: plugin path must not be empty",
            ));
        }
        let mut preset = None;
        let mut params: Vec<VstParamAssignment> = Vec::new();
        for (index, item) in list_items(&options, "vst options")?.iter().enumerate() {
            let context = format!("vst options[{index}]");
            let fields = list_items(item, &context)?;
            let Some(tag_value) = fields.first() else {
                return Err(fail(
                    ErrorKind::Generic,
                    format!("{context}: empty VST option (expected (preset path) or (param id-or-name value))"),
                ));
            };
            let tag = string_from_steel(tag_value, &format!("{context} tag"))?;
            match tag.as_str() {
                "preset" => {
                    if fields.len() != 2 {
                        return Err(fail(
                            ErrorKind::Generic,
                            format!(
                                "{context}: preset option must be (preset path), got {} field(s)",
                                fields.len()
                            ),
                        ));
                    }
                    if preset.is_some() {
                        return Err(fail(
                            ErrorKind::Generic,
                            format!("{context}: a VST source may reference only one preset"),
                        ));
                    }
                    let preset_path =
                        string_from_steel(&fields[1], &format!("{context} preset path"))?;
                    if preset_path.trim().is_empty() {
                        return Err(fail(
                            ErrorKind::Generic,
                            format!("{context}: preset path must not be empty"),
                        ));
                    }
                    preset = Some(preset_path);
                }
                "param" => {
                    if fields.len() != 3 {
                        return Err(fail(
                            ErrorKind::Generic,
                            format!(
                                "{context}: param option must be (param id-or-name value), got {} field(s)",
                                fields.len()
                            ),
                        ));
                    }
                    let param = parse_vst_param_ref(&fields[1], &format!("{context} parameter"))?;
                    let value = in_range(
                        finite_number(fields[2].clone(), &format!("{context} value"))?,
                        0.0,
                        1.0,
                        &format!("{context} value (normalized 0..=1)"),
                    )?;
                    if params.iter().any(|existing| existing.param == param) {
                        return Err(fail(
                            ErrorKind::Generic,
                            format!("{context}: duplicate VST parameter {}", param.summary()),
                        ));
                    }
                    params.push(VstParamAssignment { param, value });
                }
                other => {
                    return Err(fail(
                        ErrorKind::Generic,
                        format!(
                            "{context}: unknown VST option `{other}` (expected `preset` or `param`)"
                        ),
                    ))
                }
            }
        }
        Ok(SoundSource::Vst(VstSource {
            path,
            preset,
            params,
            source: source.clone(),
        }))
    })
}

/// `(%vst-parameters source path)` returns
/// `(id name unit min max default step-count automatable)` records for every parameter the
/// VST3 instrument exposes.
fn prim_vst_parameters(origin: SteelVal, path: SteelVal) -> SteelResult<SteelVal> {
    located(&origin, |_| {
        let path = string_from_steel(&path, "vst-parameters path")?;
        if path.trim().is_empty() {
            return Err(fail(
                ErrorKind::Generic,
                "vst-parameters: plugin path must not be empty",
            ));
        }
        let instrument = crate::vst::VstInstrument::load(
            std::path::Path::new(&path),
            crate::audio::DEFAULT_SAMPLE_RATE,
            120.0,
        )
        .map_err(|error| {
            fail(
                ErrorKind::Generic,
                format!("vst-parameters `{path}`: {error:#}"),
            )
        })?;
        let records: Vec<SteelVal> = instrument
            .parameters()
            .iter()
            .map(|parameter| {
                SteelVal::ListV(
                    vec![
                        SteelVal::IntV(parameter.id as isize),
                        SteelVal::StringV(parameter.name.clone().into()),
                        SteelVal::StringV(parameter.unit.clone().into()),
                        SteelVal::NumV(parameter.min),
                        SteelVal::NumV(parameter.max),
                        SteelVal::NumV(parameter.default),
                        SteelVal::IntV(parameter.step_count as isize),
                        SteelVal::BoolV(parameter.automatable),
                    ]
                    .into(),
                )
            })
            .collect();
        Ok(SteelVal::ListV(records.into()))
    })
}

/// `(%vst-note-expressions source path)` returns raw discovery records:
/// `(type-id title short-title unit min max default step-count bipolar one-shot absolute)`.
/// The prelude maps type IDs to readable standard names where possible.
fn prim_vst_note_expressions(origin: SteelVal, path: SteelVal) -> SteelResult<SteelVal> {
    located(&origin, |_| {
        let path = string_from_steel(&path, "vst-note-expressions path")?;
        if path.trim().is_empty() {
            return Err(fail(
                ErrorKind::Generic,
                "vst-note-expressions: plugin path must not be empty",
            ));
        }
        let instrument = crate::vst::VstInstrument::load(
            std::path::Path::new(&path),
            crate::audio::DEFAULT_SAMPLE_RATE,
            120.0,
        )
        .map_err(|error| {
            fail(
                ErrorKind::Generic,
                format!("vst-note-expressions `{path}`: {error:#}"),
            )
        })?;
        let records: Vec<SteelVal> = instrument
            .note_expressions()
            .iter()
            .map(|expression| {
                SteelVal::ListV(
                    vec![
                        SteelVal::IntV(expression.kind as isize),
                        SteelVal::StringV(expression.title.clone().into()),
                        SteelVal::StringV(expression.short_title.clone().into()),
                        SteelVal::StringV(expression.units.clone().into()),
                        SteelVal::NumV(expression.min),
                        SteelVal::NumV(expression.max),
                        SteelVal::NumV(expression.default_value),
                        SteelVal::IntV(expression.step_count as isize),
                        SteelVal::BoolV(expression.is_bipolar),
                        SteelVal::BoolV(expression.is_one_shot),
                        SteelVal::BoolV(expression.is_absolute),
                    ]
                    .into(),
                )
            })
            .collect();
        Ok(SteelVal::ListV(records.into()))
    })
}

pub(super) fn register(engine: &mut Engine) {
    engine.register_fn("%soundfont", prim_soundfont);
    engine.register_fn("%vst", prim_vst);
    engine.register_fn("%vst-parameters", prim_vst_parameters);
    engine.register_fn("%vst-note-expressions", prim_vst_note_expressions);
}
