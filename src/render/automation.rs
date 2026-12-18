use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{anyhow, ensure, Result};

use crate::automation::ParamLane;
use crate::music::{
    format_beat, AudioEffect, Beat, Bus, ParamEvent, ParamEventKind, ParamTarget, Session, Track,
};
use crate::vst::{self, VstParameterInfo};

use super::prepare::FxAutomation;
use crate::source::source_suffix;

pub(super) fn fx_chain_automation(
    automation: &HashMap<ParamTarget, ParamLane>,
    effect_count: usize,
    select: impl Fn(&ParamTarget) -> Option<(usize, String)>,
) -> FxAutomation {
    let mut chains = vec![HashMap::new(); effect_count];
    for (target, lane) in automation {
        if let Some((index, param)) = select(target) {
            if let Some(chain) = chains.get_mut(index) {
                chain.insert(param, lane.clone());
            }
        }
    }
    chains
}

fn effect_param_range(effect: &AudioEffect, param: &str, context: &str) -> Result<(f64, f64)> {
    let spec = effect.parameter_spec(param).ok_or_else(|| {
        let names: Vec<&str> = effect
            .parameter_specs()
            .iter()
            .map(|spec| spec.name)
            .collect();
        anyhow!(
            "{context}: unknown parameter `{param}` for {} (available: {})",
            effect.summary(),
            names.join(", ")
        )
    })?;
    ensure!(
        spec.automatable,
        "{context}: parameter `{param}` of {} is not automatable yet",
        effect.summary()
    );
    Ok((spec.min, spec.max))
}

pub(super) fn prepare_automation(
    events: &[ParamEvent],
    session: &Session,
    track_names: &BTreeMap<String, ()>,
    bus_map: &BTreeMap<String, &Bus>,
    vst_param_tables: &HashMap<String, Vec<VstParameterInfo>>,
    project_root: &Path,
) -> Result<HashMap<ParamTarget, ParamLane>> {
    let track_map: BTreeMap<&str, &Track> = session
        .tracks
        .iter()
        .map(|track| (track.name.as_str(), track))
        .collect();
    let session_at = source_suffix(&session.source, project_root);
    let mut grouped: HashMap<ParamTarget, Vec<ParamEvent>> = HashMap::new();
    for (index, event) in events.iter().enumerate() {
        let context = format!(
            "automation[{index}] ({}){session_at}",
            event.target.summary()
        );
        let range: Option<(f64, f64)> = match &event.target {
            ParamTarget::TrackGain(name) | ParamTarget::TrackPan(name) => {
                ensure!(
                    track_names.contains_key(name),
                    "{context}: unknown track `{name}`"
                );
                event.target.value_range()
            }
            ParamTarget::BusGain(name) | ParamTarget::BusPan(name) => {
                ensure!(
                    bus_map.contains_key(name),
                    "{context}: unknown bus `{name}`"
                );
                event.target.value_range()
            }
            ParamTarget::TrackFx {
                name,
                index: fx_index,
                param,
            } => {
                let track = track_map
                    .get(name.as_str())
                    .ok_or_else(|| anyhow!("{context}: unknown track `{name}`"))?;
                let effect = track.fx.get(*fx_index).ok_or_else(|| {
                    anyhow!(
                        "{context}: track `{name}` has no effect at index {fx_index} ({} effect(s))",
                        track.fx.len()
                    )
                })?;
                Some(effect_param_range(effect, param, &context)?)
            }
            ParamTarget::BusFx {
                name,
                index: fx_index,
                param,
            } => {
                let bus = bus_map
                    .get(name)
                    .ok_or_else(|| anyhow!("{context}: unknown bus `{name}`"))?;
                let effect = bus.fx.get(*fx_index).ok_or_else(|| {
                    anyhow!(
                        "{context}: bus `{name}` has no effect at index {fx_index} ({} effect(s))",
                        bus.fx.len()
                    )
                })?;
                Some(effect_param_range(effect, param, &context)?)
            }
            ParamTarget::MasterFx {
                index: fx_index,
                param,
            } => {
                let effect = session.master_fx.get(*fx_index).ok_or_else(|| {
                    anyhow!(
                        "{context}: master has no effect at index {fx_index} ({} effect(s))",
                        session.master_fx.len()
                    )
                })?;
                Some(effect_param_range(effect, param, &context)?)
            }
            ParamTarget::TrackSourceParam { name, param } => {
                ensure!(
                    track_names.contains_key(name),
                    "{context}: unknown track `{name}`"
                );
                let parameters = vst_param_tables.get(name).ok_or_else(|| {
                    anyhow!(
                        "{context}: track `{name}` is not a VST instrument track; source parameters only exist on VST tracks"
                    )
                })?;
                let id = vst::resolve_parameter_ref(parameters, param)
                    .map_err(|error| anyhow!("{context}: {error}"))?;
                let parameter = parameters
                    .iter()
                    .find(|parameter| parameter.id == id)
                    .expect("resolved VST parameter id must exist in its table");
                ensure!(
                    parameter.automatable && !parameter.read_only,
                    "{context}: VST parameter {} is not automatable (read-only or not flagged automatable by the plugin)",
                    vst::parameter_label(parameter)
                );
                event.target.value_range()
            }
        };
        let check_value = |value: f64, label: &str| -> Result<()> {
            ensure!(
                value.is_finite(),
                "{context}: {label} value must be finite, got {value}"
            );
            if let Some((min, max)) = range {
                ensure!(
                    (min..=max).contains(&value),
                    "{context}: {label} value must be in {min}..={max}, got {value}"
                );
            }
            Ok(())
        };
        match &event.kind {
            ParamEventKind::Step { at, value } => {
                ensure!(
                    *at >= Beat::from_integer(0),
                    "{context}: negative time {}",
                    format_beat(*at)
                );
                check_value(*value, "step")?;
            }
            ParamEventKind::Ramp {
                start,
                end,
                from,
                to,
            } => {
                ensure!(
                    *start >= Beat::from_integer(0),
                    "{context}: negative start time {}",
                    format_beat(*start)
                );
                ensure!(
                    *end > *start,
                    "{context}: ramp end {} must be greater than start {}",
                    format_beat(*end),
                    format_beat(*start)
                );
                check_value(*from, "ramp start")?;
                check_value(*to, "ramp end")?;
            }
        }
        grouped
            .entry(event.target.clone())
            .or_default()
            .push(event.clone());
    }

    let mut lanes = HashMap::new();
    for (target, mut lane_events) in grouped {
        lane_events.sort_by(|left, right| {
            left.start()
                .cmp(&right.start())
                .then(left.end().cmp(&right.end()))
        });
        for pair in lane_events.windows(2) {
            let (previous, next) = (&pair[0], &pair[1]);
            ensure!(
                next.start() > previous.start() && next.start() >= previous.end(),
                "automation for {} has overlapping or duplicate events around beat {}",
                target.summary(),
                format_beat(next.start())
            );
        }
        lanes.insert(target, ParamLane::from_events(&lane_events));
    }
    Ok(lanes)
}
