use anyhow::{anyhow, bail, Result};
use vst3_host::Parameter as HostParameter;

use crate::music::VstParamRef;

/// One plugin parameter in normalized VST3 terms: `min=0`, `max=1`, `default` and `value`
/// are normalized 0..=1. `step_count` follows VST3 semantics: 0 is continuous, 1 is a
/// two-state parameter, and `n` means `n + 1` discrete values.
#[derive(Clone, Debug, PartialEq)]
pub struct VstParameterInfo {
    pub id: u32,
    pub name: String,
    pub unit: String,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub step_count: i32,
    pub automatable: bool,
    pub read_only: bool,
    pub bypass: bool,
    pub value: f64,
}

/// Resolve an ID or unique parameter name against a parameter table.
pub fn resolve_parameter_ref(
    parameters: &[VstParameterInfo],
    reference: &VstParamRef,
) -> Result<u32> {
    match reference {
        VstParamRef::Id(id) => {
            if parameters.iter().any(|parameter| parameter.id == *id) {
                Ok(*id)
            } else {
                Err(missing_parameter_error(parameters, *id))
            }
        }
        VstParamRef::Name(name) => {
            let matches: Vec<&VstParameterInfo> = parameters
                .iter()
                .filter(|parameter| parameter.name == *name)
                .collect();
            match matches.as_slice() {
                [parameter] => Ok(parameter.id),
                [] => bail!(
                    "VST plugin has no parameter named \"{name}\" (available: {})",
                    parameter_preview(parameters)
                ),
                _ => {
                    let ids = matches
                        .iter()
                        .map(|parameter| parameter.id.to_string())
                        .collect::<Vec<_>>()
                        .join(", ");
                    bail!(
                        "VST parameter name \"{name}\" is ambiguous (matches ids {ids}); address it by ID instead"
                    )
                }
            }
        }
    }
}

/// Human-readable parameter label for diagnostics.
pub fn parameter_label(parameter: &VstParameterInfo) -> String {
    format!("{} (id {})", parameter.name, parameter.id)
}

pub(super) fn parameter_preview(parameters: &[VstParameterInfo]) -> String {
    if parameters.is_empty() {
        return "none".to_string();
    }
    let mut items: Vec<String> = parameters
        .iter()
        .take(12)
        .map(|parameter| format!("{} \"{}\"", parameter.id, parameter.name))
        .collect();
    if parameters.len() > items.len() {
        items.push(format!("... ({} total)", parameters.len()));
    }
    items.join(", ")
}

pub(super) fn missing_parameter_error(parameters: &[VstParameterInfo], id: u32) -> anyhow::Error {
    anyhow!(
        "VST plugin has no parameter with id {id} (available: {})",
        parameter_preview(parameters)
    )
}

pub(super) fn from_host_parameter(parameter: HostParameter) -> VstParameterInfo {
    VstParameterInfo {
        id: parameter.id,
        name: parameter.name,
        unit: parameter.unit,
        min: parameter.min,
        max: parameter.max,
        default: parameter.default,
        step_count: parameter.step_count,
        automatable: parameter.can_automate,
        read_only: parameter.is_read_only,
        bypass: parameter.is_bypass,
        value: parameter.value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(id: u32, name: &str) -> VstParameterInfo {
        VstParameterInfo {
            id,
            name: name.to_string(),
            unit: String::new(),
            min: 0.0,
            max: 1.0,
            default: 0.5,
            step_count: 0,
            automatable: true,
            read_only: false,
            bypass: false,
            value: 0.5,
        }
    }

    #[test]
    fn resolves_parameter_ids_and_unique_names() {
        let parameters = vec![param(0, "Volume"), param(7, "Cutoff")];
        assert_eq!(
            resolve_parameter_ref(&parameters, &VstParamRef::Id(7)).unwrap(),
            7
        );
        assert_eq!(
            resolve_parameter_ref(&parameters, &VstParamRef::Name("Cutoff".into())).unwrap(),
            7
        );
        assert!(resolve_parameter_ref(&parameters, &VstParamRef::Id(9)).is_err());
        assert!(resolve_parameter_ref(&parameters, &VstParamRef::Name("Nope".into())).is_err());
    }

    #[test]
    fn duplicate_parameter_names_require_an_id() {
        let parameters = vec![param(1, "Level"), param(2, "Level")];
        let error = resolve_parameter_ref(&parameters, &VstParamRef::Name("Level".into()))
            .unwrap_err()
            .to_string();
        assert!(error.contains("ambiguous"), "{error}");
        assert!(error.contains("1, 2"), "{error}");
    }
}
