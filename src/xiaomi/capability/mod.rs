mod air_conditioner;
mod curtain;
mod description;
mod fan;
mod group;
mod heater;
mod light;
mod model;
mod native;
mod outlet;
mod patch;
mod relay;
mod repair;
mod sensor;
mod source;
mod state_sensor;
mod thermostat;
pub(crate) use group::parse_group;
pub(crate) use model::FanSpeedEncoding;
pub(crate) use model::{
    ActionBinding, AirConditionerBindings, AirConditionerModeBinding, AirConditionerSpeedBinding,
    HeaterBindings, HeaterFeedbackBinding, SharedFanChannel, SharedFanSpeedBinding,
    ThermostatTemperatureBinding,
};
pub(crate) use model::{
    AppliedPatch, BatteryBinding, BrightnessBinding, CapabilityError, ColorBinding,
    CurtainBindings, CurtainMotorBinding, CurtainPositionBinding, CurtainStatusBinding,
    FanBindings, FanModeBinding, FanSpeedBinding, LightBindings, MeasurementBinding,
    MeasurementUnit, ModeBinding, NumericFormat, ParsedDevice, ParsedFunction, PropertyBinding,
    RecognitionDiagnostic, RecognitionMetadata, TemperatureBinding,
};
pub(crate) use native::LanProtocol;
pub(crate) use native::{NativeDescription, ReadInput, RelatedScope, SHARED_FEEDBACK_CHANNEL};
pub(crate) use repair::{GroupIssue, RepairPlan, compose_group_light};
pub(crate) use source::{RawDescription, SourceDescription, SourceDiagnostic};

const MISSING_BATTERY_SERVICE: &str = "battery service is missing";

pub(crate) fn is_load_panel_type(value: &str) -> bool {
    description::Urn::parse(value).is_ok_and(|urn| is_load_panel_urn(&urn))
}

fn is_load_panel_urn(urn: &description::Urn<'_>) -> bool {
    urn.standard("device", "switch", 0x0000a003)
        || urn.standard("device", "control-panel", 0x0000a099)
}
pub(crate) use state_sensor::{
    EventArgument, EventBinding, MotionBinding, StateBinding, StateMapping, StateValue,
};

pub(crate) fn is_light_group(did: &str, model: &str) -> bool {
    did.starts_with("group.") || model == "mijia.light.group3"
}

pub(crate) fn parse_device_for_model(
    key: crate::device::DeviceKey,
    model: &str,
    instance: &serde_json::Value,
) -> Result<ParsedDevice, CapabilityError> {
    validate_source_identity(&key)?;
    // Groups are never classified here: admission comes only from confirmed
    // catalog relations, which call `parse_group` directly.
    recognize_device(key, model, description::Description::parse(instance)?)
}

fn recognize_device(
    key: crate::device::DeviceKey,
    model: &str,
    description: description::Description<'_>,
) -> Result<ParsedDevice, CapabilityError> {
    let mut diagnostics = Vec::new();
    let mut patches = Vec::new();
    let (mut functions, refresh_trigger) =
        outlet::candidates(model, &description, &mut diagnostics, &mut patches);
    functions.extend(relay::candidates(&description, &mut diagnostics));
    for service in &description.services {
        let diagnostic = |kind: &str, error: CapabilityError| RecognitionDiagnostic {
            target: format!("{kind}:{}", service.iid),
            reason: error.to_string(),
        };
        let candidate = if service.urn.standard("service", "air-conditioner", 0x780f) {
            Some(
                air_conditioner::parse_air_conditioner(&description, &mut diagnostics)
                    .and_then(|bindings| {
                        if model == "lumi.acpartner.mcn04" {
                            let bindings = patch::mcn04::parse(model, &description, bindings)?;
                            patches.push(patch::mcn04::PATCH.applied(bindings.function_id()));
                            Ok(bindings)
                        } else {
                            Ok(bindings)
                        }
                    })
                    .map(|bindings| ParsedFunction::air_conditioner_control("空调", bindings))
                    .map_err(|error| diagnostic("air-conditioner", error)),
            )
        } else if service.urn.standard("service", "ptc-bath-heater", 0x783b) {
            Some(
                heater::parse_heater_service(service)
                    .map(|bindings| ParsedFunction::heater_control("暖风", bindings))
                    .map_err(|error| diagnostic("heater", error)),
            )
        } else if service.urn.standard("service", "light", 0x7802) {
            Some(
                light::parse_light_service(service, &mut diagnostics)
                    .map_err(|error| diagnostic("light", error)),
            )
        } else if service.urn.standard("service", "fan", 0x7808) {
            Some(
                fan::parse_fan_service(
                    model,
                    &description,
                    service,
                    &mut diagnostics,
                    &mut patches,
                )
                .map(|fan| {
                    ParsedFunction::fan_control(format!("fan:{}", service.iid), "风扇", fan)
                }),
            )
        } else if service.urn.standard("service", "curtain", 0x7816) {
            Some(
                curtain::parse_curtain_service(service)
                    .map_err(|error| diagnostic("curtain", error)),
            )
        } else {
            None
        };
        if let Some(candidate) = candidate {
            match candidate {
                Ok(function) => functions.push(function),
                Err(diagnostic) => diagnostics.push(diagnostic),
            }
        }
    }
    patch::ls2307::apply(
        model,
        &description,
        &mut functions,
        &mut diagnostics,
        &mut patches,
    );
    patch::bhf::apply(
        model,
        &description,
        &mut functions,
        &mut diagnostics,
        &mut patches,
    );
    functions.extend(sensor::measurements(&description, &mut diagnostics));
    functions.extend(state_sensor::functions(&description, &mut diagnostics));
    let mut owners = std::collections::BTreeMap::<PropertyBinding, Vec<usize>>::new();
    for (index, function) in functions.iter().enumerate() {
        for binding in function.bindings() {
            owners.entry(binding).or_default().push(index);
        }
    }
    let mut conflicts = std::collections::HashSet::new();
    for (binding, indexes) in owners {
        if indexes.len() > 1 {
            for index in indexes {
                conflicts.insert(index);
                diagnostics.push(RecognitionDiagnostic {
                    target: functions[index].id().into(),
                    reason: format!(
                        "binding {}.{} has ambiguous ownership",
                        binding.siid, binding.piid
                    ),
                });
            }
        }
    }
    functions = functions
        .into_iter()
        .enumerate()
        .filter_map(|(i, function)| (!conflicts.contains(&i)).then_some(function))
        .collect();
    patches.retain(|patch| {
        functions
            .iter()
            .any(|function| function.id() == patch.target)
    });
    if functions.is_empty() {
        return Err(if !diagnostics.is_empty() {
            CapabilityError::NoCapabilities(
                diagnostics
                    .into_iter()
                    .map(|issue| format!("{}: {}", issue.target, issue.reason))
                    .collect(),
            )
        } else {
            CapabilityError::UnsupportedDevice
        });
    }
    let (battery, mut battery_issue) = sensor::battery(&description);
    if battery_issue.as_deref() == Some(MISSING_BATTERY_SERVICE)
        && functions
            .iter()
            .all(|function| !function.kind().is_read_only())
    {
        battery_issue = None;
    }
    let core = functions
        .iter()
        .filter(|function| is_core(&description.urn, function))
        .map(|function| function.id().to_owned())
        .collect();
    let metadata = RecognitionMetadata {
        category: description.urn.name.into(),
        core,
        patches,
        diagnostics,
    };
    ParsedDevice::from_parts(
        key,
        functions,
        refresh_trigger,
        battery,
        battery_issue,
        metadata,
    )
}

fn validate_source_identity(key: &crate::device::DeviceKey) -> Result<(), CapabilityError> {
    if key.source != "xiaomi" || key.id.is_empty() || key.id.chars().any(char::is_control) {
        Err(CapabilityError::InvalidDescription("source identity"))
    } else {
        Ok(())
    }
}

fn is_core(urn: &description::Urn<'_>, function: &ParsedFunction) -> bool {
    use crate::device::FunctionKind;
    match function.kind() {
        FunctionKind::Light(_) => {
            urn.standard("device", "light", 0xa001) || urn.standard("device", "night-light", 0xa0ab)
        }
        FunctionKind::Fan { .. } => urn.standard("device", "fan", 0xa005),
        FunctionKind::AirConditioner { .. } => {
            urn.standard("device", "air-condition-outlet", 0xa045)
                || urn.standard("device", "air-conditioner", 0xa004)
        }
        FunctionKind::Heater { .. } => urn.standard("device", "bath-heater", 0xa028),
        FunctionKind::Curtain => urn.standard("device", "curtain", 0xa00c),
        FunctionKind::Outlet => urn.standard("device", "outlet", 0xa002),
        FunctionKind::Relay => {
            urn.standard("device", "switch", 0xa003)
                || urn.standard("device", "control-panel", 0xa099)
        }
        FunctionKind::Temperature(_) | FunctionKind::Humidity(_) => {
            urn.standard("device", "temperature-humidity-sensor", 0xa00a)
        }
        FunctionKind::Contact => urn.standard("device", "magnet-sensor", 0xa016),
        FunctionKind::Motion => urn.standard("device", "motion-sensor", 0xa014),
        FunctionKind::Occupancy => urn.standard("device", "occupancy-sensor", 0xa0bf),
        FunctionKind::CarbonDioxide(_) | FunctionKind::Illuminance(_) => false,
    }
}

#[cfg(test)]
pub(crate) mod tests;
