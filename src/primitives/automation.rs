use steel::rerrs::ErrorKind;
use steel::rvals::SteelVal;
use steel::steel_vm::engine::Engine;
use steel::steel_vm::register_fn::RegisterFn;

use crate::music::{
    format_beat, validate_bus_or_track_name, ParamEvent, ParamEventKind, ParamTarget,
};

use super::convert::{
    fail, finite_number, int_from_steel, list_items, located, parse_beat_at_least_zero,
    string_from_steel, SteelResult,
};
use super::source::parse_vst_param_ref;

fn parse_param_target(value: &SteelVal, context: &str) -> SteelResult<ParamTarget> {
    let fields = list_items(value, context)?;
    if fields.len() < 3 {
        return Err(fail(
            ErrorKind::Generic,
            format!(
                "{context}: parameter target must be (track|bus name gain|pan), \
                 (track|bus name fx index param), (track name source param id-or-name) \
                 or (master fx index param); got {} field(s)",
                fields.len()
            ),
        ));
    }
    let owner = string_from_steel(&fields[0], &format!("{context} target owner"))?;
    let parse_index = |field: &SteelVal| -> SteelResult<usize> {
        let index = int_from_steel(field, &format!("{context} effect index"))?;
        if index < 0 {
            return Err(fail(
                ErrorKind::Generic,
                format!("{context}: effect index must not be negative, got {index}"),
            ));
        }
        usize::try_from(index).map_err(|_| {
            fail(
                ErrorKind::Generic,
                format!("{context}: effect index {index} is too large"),
            )
        })
    };
    let parse_param_name = |field: &SteelVal| -> SteelResult<String> {
        let param = string_from_steel(field, &format!("{context} parameter name"))?;
        if param.trim().is_empty() {
            return Err(fail(
                ErrorKind::Generic,
                format!("{context}: parameter name must not be empty"),
            ));
        }
        Ok(param)
    };

    match (owner.as_str(), fields.len()) {
        ("master", 4) => {
            let kind = string_from_steel(&fields[1], &format!("{context} target kind"))?;
            if kind != "fx" {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: master target must be (master fx index param), got `{kind}`"
                    ),
                ));
            }
            let index = parse_index(&fields[2])?;
            let param = parse_param_name(&fields[3])?;
            Ok(ParamTarget::MasterFx { index, param })
        }
        ("track" | "bus", 3) => {
            let name = string_from_steel(&fields[1], &format!("{context} target name"))?;
            validate_bus_or_track_name(&name, "route")
                .map_err(|message| fail(ErrorKind::Generic, format!("{context}: {message}")))?;
            let param = string_from_steel(&fields[2], &format!("{context} target parameter"))?;
            match (owner.as_str(), param.as_str()) {
                ("track", "gain") => Ok(ParamTarget::TrackGain(name)),
                ("track", "pan") => Ok(ParamTarget::TrackPan(name)),
                ("bus", "gain") => Ok(ParamTarget::BusGain(name)),
                ("bus", "pan") => Ok(ParamTarget::BusPan(name)),
                _ => Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: unsupported parameter target `{owner} {name} {param}`; \
                         use track/bus gain/pan or an fx target"
                    ),
                )),
            }
        }
        ("track" | "bus", 5) => {
            let name = string_from_steel(&fields[1], &format!("{context} target name"))?;
            validate_bus_or_track_name(&name, "route")
                .map_err(|message| fail(ErrorKind::Generic, format!("{context}: {message}")))?;
            let kind = string_from_steel(&fields[2], &format!("{context} target kind"))?;
            match kind.as_str() {
                "fx" => {
                    let index = parse_index(&fields[3])?;
                    let param = parse_param_name(&fields[4])?;
                    if owner == "track" {
                        Ok(ParamTarget::TrackFx { name, index, param })
                    } else {
                        Ok(ParamTarget::BusFx { name, index, param })
                    }
                }
                "source" if owner == "track" => {
                    let subkind =
                        string_from_steel(&fields[3], &format!("{context} source parameter kind"))?;
                    if subkind != "param" {
                        return Err(fail(
                            ErrorKind::Generic,
                            format!(
                                "{context}: target must be (track name source param id-or-name), got source `{subkind}`"
                            ),
                        ));
                    }
                    let param = parse_vst_param_ref(&fields[4], &format!("{context} VST parameter"))?;
                    Ok(ParamTarget::TrackSourceParam { name, param })
                }
                other => Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: unsupported parameter target kind `{other}` for `{owner}`; \
                         expected (track|bus name fx index param) or (track name source param id-or-name)"
                    ),
                )),
            }
        }
        _ => Err(fail(
            ErrorKind::Generic,
            format!(
                "{context}: unsupported parameter target `{owner}` with {} field(s); \
                 expected (track|bus name gain|pan), (track|bus name fx index param), \
                 (track name source param id-or-name) or (master fx index param)",
                fields.len()
            ),
        )),
    }
}

fn parse_param_value(target: &ParamTarget, value: &SteelVal, context: &str) -> SteelResult<f64> {
    let number = finite_number(value.clone(), context)?;
    if let Some((min, max)) = target.value_range() {
        if !(min..=max).contains(&number) {
            return Err(fail(
                ErrorKind::Generic,
                format!(
                    "{context}: value {number} is outside {min}..={max} for {}",
                    target.summary()
                ),
            ));
        }
    }
    Ok(number)
}

fn parse_param_event(item: &SteelVal, index: usize) -> SteelResult<ParamEvent> {
    let context = format!("automation[{index}]");
    let fields = list_items(item, &context)?;
    let Some(tag_value) = fields.first() else {
        return Err(fail(
            ErrorKind::Generic,
            format!("{context}: empty automation event"),
        ));
    };
    let tag = string_from_steel(tag_value, &format!("{context} tag"))?;
    match tag.as_str() {
        "param" => {
            if fields.len() != 4 {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: param event must be (param at target value), got {} field(s)",
                        fields.len()
                    ),
                ));
            }
            let at = parse_beat_at_least_zero(&fields[1], &format!("{context} time"))?;
            let target = parse_param_target(&fields[2], &format!("{context} target"))?;
            let value = parse_param_value(&target, &fields[3], &format!("{context} value"))?;
            Ok(ParamEvent {
                target,
                kind: ParamEventKind::Step { at, value },
            })
        }
        "ramp" => {
            if fields.len() != 6 {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: ramp event must be (ramp start end target from to), got {} field(s)",
                        fields.len()
                    ),
                ));
            }
            let start = parse_beat_at_least_zero(&fields[1], &format!("{context} start"))?;
            let end = parse_beat_at_least_zero(&fields[2], &format!("{context} end"))?;
            if end <= start {
                return Err(fail(
                    ErrorKind::Generic,
                    format!(
                        "{context}: ramp end ({}) must be greater than start ({})",
                        format_beat(end),
                        format_beat(start)
                    ),
                ));
            }
            let target = parse_param_target(&fields[3], &format!("{context} target"))?;
            let from = parse_param_value(&target, &fields[4], &format!("{context} from"))?;
            let to = parse_param_value(&target, &fields[5], &format!("{context} to"))?;
            Ok(ParamEvent {
                target,
                kind: ParamEventKind::Ramp {
                    start,
                    end,
                    from,
                    to,
                },
            })
        }
        other => Err(fail(
            ErrorKind::Generic,
            format!("{context}: unknown automation event `{other}` (expected `param` or `ramp`)"),
        )),
    }
}

pub(super) fn parse_automation(value: &SteelVal, context: &str) -> SteelResult<Vec<ParamEvent>> {
    let mut parsed = Vec::new();
    for (index, item) in list_items(value, context)?.iter().enumerate() {
        parsed.push(parse_param_event(item, index)?);
    }
    Ok(parsed)
}

/// `(%check-param-event source at target value)` validates a step event; the Scheme
/// `param-event` helper returns the tagged plain list.
fn prim_check_param_event(
    origin: SteelVal,
    at: SteelVal,
    target: SteelVal,
    value: SteelVal,
) -> SteelResult<SteelVal> {
    located(&origin, |_| {
        let record =
            SteelVal::ListV(vec![SteelVal::SymbolV("param".into()), at, target, value].into());
        parse_param_event(&record, 0)?;
        Ok(SteelVal::Void)
    })
}

/// `(%check-param-ramp source start end target from to)` validates a ramp event.
fn prim_check_param_ramp(
    origin: SteelVal,
    start: SteelVal,
    end: SteelVal,
    target: SteelVal,
    from: SteelVal,
    to: SteelVal,
) -> SteelResult<SteelVal> {
    located(&origin, |_| {
        let record = SteelVal::ListV(
            vec![
                SteelVal::SymbolV("ramp".into()),
                start,
                end,
                target,
                from,
                to,
            ]
            .into(),
        );
        parse_param_event(&record, 0)?;
        Ok(SteelVal::Void)
    })
}

pub(super) fn register(engine: &mut Engine) {
    engine.register_fn("%check-param-event", prim_check_param_event);
    engine.register_fn("%check-param-ramp", prim_check_param_ramp);
}
