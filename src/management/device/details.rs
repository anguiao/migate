use super::{Catalog, CommunicationDetails, Intent};
use crate::{
    app::catalog::Device,
    configuration::{GroupRelation, RelayType},
    device::{
        AirConditionerFanSpeed, AirConditionerMode, AmbientTemperature, BatterySnapshot, DeviceKey,
        Function, FunctionDescription, FunctionKey, FunctionKind, FunctionState,
        MeasurementSnapshot, RelayMode, TemperatureSourceState,
    },
    xiaomi::{
        adapter::FunctionStatus,
        capability::{EventBinding, ParsedFunction, PropertyBinding, RecognitionMetadata},
    },
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Details {
    pub device: Device,
    pub model: Option<String>,
    pub instance_type: Option<String>,
    pub root_version: u32,
    pub identity: Option<Identity>,
    pub recognition: Option<RecognitionMetadata>,
    pub battery: Option<BatterySnapshot>,
    pub battery_last_known: bool,
    pub battery_binding: Option<PropertyBinding>,
    pub battery_service_missing: bool,
    pub refresh_trigger: Option<PropertyBinding>,
    pub functions: Vec<FunctionDetails>,
    pub communication: Option<CommunicationDetails>,
    pub group: Option<Group>,
    pub memberships: Vec<Membership>,
    pub configurable: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Identity {
    pub endpoint: u16,
    pub unique_id: String,
    pub configuration_version: u32,
    pub published: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Group {
    pub relation: GroupRelation,
    pub state_source: GroupSource,
    pub repair_reason: Option<String>,
    pub member_issues: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum GroupSource {
    Members,
    Native,
    NativeWithMemberColor,
    Unpublished,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Membership {
    pub did: String,
    pub physical: bool,
    pub published: bool,
    pub active: bool,
    pub error: Option<String>,
    pub has_description: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct FunctionDetails {
    pub id: String,
    pub endpoint: Option<u16>,
    pub state: FunctionState,
    pub temperature_source: Option<TemperatureSourceState>,
    pub ambient: Option<AmbientTemperature>,
    pub source: Option<Sensor>,
    pub relay: Option<Relay>,
    pub capabilities: Capabilities,
    pub native_capabilities: Capabilities,
    pub properties: Vec<PropertyBinding>,
    pub event: Option<EventBinding>,
    pub arguments: Vec<PropertyBinding>,
    pub mapping_issue: Option<String>,
    pub pending: Vec<Intent>,
    pub constraints_ready: Option<bool>,
    pub constraints: Vec<ControlRange>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Relay {
    pub identity: Identity,
    pub saved_mode: Option<RelayMode>,
    pub mapping: RelayType,
    pub power: PropertyBinding,
    pub mode: PropertyBinding,
    pub mode_notify: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Sensor {
    pub key: FunctionKey,
    pub name: String,
    pub last_reading: Option<MeasurementSnapshot>,
    pub communication: Option<FunctionStatus>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ControlRange {
    pub mode: AirConditionerMode,
    pub temperatures: Vec<i16>,
    pub speeds: Vec<AirConditionerFanSpeed>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Capabilities {
    Outlet,
    Relay,
    Curtain,
    Contact,
    Motion,
    Occupancy,
    Light {
        brightness: bool,
        temperature_kelvin: Option<(u32, u32)>,
        rgb: bool,
    },
    Fan {
        horizontal_swing: bool,
        speed_count: u8,
    },
    Thermostat {
        min: i16,
        max: i16,
        step: i16,
        vertical_swing: Option<bool>,
    },
    Measurement {
        min: f64,
        max: f64,
    },
}
impl From<&FunctionDescription> for Capabilities {
    fn from(d: &FunctionDescription) -> Self {
        use FunctionKind::*;
        match d.kind {
            Outlet => Self::Outlet,
            Relay => Self::Relay,
            Curtain => Self::Curtain,
            Contact => Self::Contact,
            Motion => Self::Motion,
            Occupancy => Self::Occupancy,
            Light(_) => Self::Light {
                brightness: d.supports_brightness(),
                temperature_kelvin: d.temperature_interval().map(|i| (i.min(), i.max())),
                rgb: d.supports_rgb(),
            },
            Fan {
                horizontal_swing,
                speed_count,
            } => Self::Fan {
                horizontal_swing,
                speed_count,
            },
            AirConditioner { temperature, .. } | Heater { temperature } => Self::Thermostat {
                min: temperature.min(),
                max: temperature.max(),
                step: temperature.step(),
                vertical_swing: if let AirConditioner { vertical_swing, .. } = d.kind {
                    Some(vertical_swing)
                } else {
                    None
                },
            },
            Temperature(r) | Humidity(r) | Illuminance(r) | CarbonDioxide(r) => Self::Measurement {
                min: r.min(),
                max: r.max(),
            },
        }
    }
}
impl Details {
    pub(super) fn capture(catalog: &Catalog, device: &Device) -> Self {
        let current = &catalog.current;
        let config = &current.configuration;
        let derived = &current.derived;
        let did = &device.did;
        let key = DeviceKey::new("xiaomi", did);
        let visible = catalog.access.descriptions.contains(&key);
        let diagnostic = catalog.diagnostics.device(did).filter(|_| visible);
        let raw = config.descriptions.iter().find(|r| visible && r.key == key);
        let entry = current
            .entries
            .iter()
            .find(|e| visible && e.physical.key() == &key);
        let native = entry.map(|e| e.native.device());
        let record = config
            .device(&key)
            .filter(|_| visible || catalog.access.groups.contains(did));
        let identity = record.map(|r| Identity {
            endpoint: r.endpoint,
            unique_id: r.unique_id.clone(),
            configuration_version: r.configuration_version,
            published: derived.published.contains(&key),
        });
        let recognition = entry.map(|e| {
            let mut facts = e.native.device().recognition().clone();
            if let Some(legacy) = e.native.legacy_profile() {
                facts.patches.push(legacy.patch());
            }
            facts
        });
        let mut functions = Vec::new();
        if let Some(entry) = entry {
            for f in entry.physical.functions() {
                let id = &f.function_key().id;
                let native = entry
                    .native
                    .device()
                    .functions()
                    .iter()
                    .find(|n| n.id() == id)
                    .expect("serving function has native bindings");
                let endpoint = record
                    .and_then(|r| r.functions.iter().find(|v| &v.id == id))
                    .map(|v| v.endpoint);
                functions.push(FunctionDetails::capture(catalog, f, native, endpoint));
            }
        }
        let memberships = derived
            .groups
            .values()
            .filter(|r| catalog.access.groups.contains(&r.group_did) && r.members.contains(did))
            .map(|r| Membership {
                did: r.group_did.clone(),
                physical: r.is_physical,
                published: derived
                    .published
                    .contains(&DeviceKey::new("xiaomi", &r.group_did)),
                active: r.active,
                error: r.error.clone(),
                has_description: r.instance_type.is_some(),
            })
            .collect();
        let relation = derived
            .groups
            .get(did)
            .filter(|_| catalog.access.groups.contains(did));
        let group = relation.map(|r| {
            let served = derived.served.get(&key);
            let mut relation = r.clone();
            relation.members.retain(|m| {
                catalog
                    .access
                    .descriptions
                    .contains(&DeviceKey::new("xiaomi", m))
            });
            Group {
                relation,
                state_source: if entry.is_none() {
                    GroupSource::Unpublished
                } else if !r.is_physical {
                    GroupSource::Members
                } else if served.is_some_and(|s| s.repair.is_some()) {
                    GroupSource::NativeWithMemberColor
                } else {
                    GroupSource::Native
                },
                repair_reason: served
                    .and_then(|s| s.repair_reason.as_ref())
                    .filter(|issue| catalog.access.can_view_group_issue(issue))
                    .map(ToString::to_string),
                member_issues: derived
                    .member_issues
                    .get(did)
                    .into_iter()
                    .flatten()
                    .filter(|issue| catalog.access.can_view_group_issue(issue))
                    .map(ToString::to_string)
                    .collect(),
            }
        });
        let battery = entry.and_then(|e| e.physical.battery_snapshot());
        Self {
            device: device.clone(),
            model: raw
                .map(|r| r.model.clone())
                .or_else(|| relation.map(|r| r.model.clone())),
            instance_type: raw
                .map(|r| r.instance_type.clone())
                .or_else(|| relation.and_then(|r| r.instance_type.clone())),
            root_version: config.root_version,
            identity,
            recognition,
            battery,
            battery_last_known: battery.is_some_and(|b| b.value.is_some())
                && diagnostic.is_some_and(|d| d.retained_sensors.iter().any(|id| id == "battery")),
            battery_binding: native.and_then(|n| n.battery()).map(|b| b.property()),
            battery_service_missing: native.is_some_and(|n| n.battery_service_missing()),
            refresh_trigger: native.and_then(|n| n.refresh_trigger()),
            functions,
            communication: diagnostic.map(CommunicationDetails::from),
            group,
            memberships,
            configurable: catalog.access.configurable_devices.contains(&key),
        }
    }
}

impl FunctionDetails {
    fn capture(
        catalog: &Catalog,
        f: &Function,
        native: &ParsedFunction,
        endpoint: Option<u16>,
    ) -> Self {
        let key = f.function_key();
        let config = &catalog.current.configuration;
        let observation = &catalog.observations[key];
        let snapshot = &observation.snapshot;
        // A retained function may outlive its authority during a directory change.
        let binding = config.sensor_bindings.get(key);
        let ambient =
            if binding.is_some_and(|k| !catalog.access.configurable_devices.contains(&k.device)) {
                Some(AmbientTemperature::SourceMissing)
            } else {
                snapshot.ambient_temperature()
            };
        let temperature_source = snapshot.temperature_source();
        let source = binding
            .filter(|k| catalog.access.configurable_devices.contains(&k.device))
            .map(|k| {
                let e = catalog
                    .current
                    .entries
                    .iter()
                    .find(|e| e.physical.key() == &k.device)
                    .expect("configurable device is installed");
                Sensor {
                    key: k.clone(),
                    name: e.physical.label(),
                    last_reading: if matches!(ambient, Some(AmbientTemperature::Available(_))) {
                        None
                    } else {
                        catalog
                            .observations
                            .get(k)
                            .and_then(|s| s.snapshot.measurement())
                    },
                    communication: catalog
                        .diagnostics
                        .device(&k.device.id)
                        .and_then(|device| device.communication.function(&k.id))
                        .cloned(),
                }
            });
        let relay = config
            .relay_channels
            .iter()
            .find(|c| &c.key == key && Some(&c.scope) == config.scope.as_ref())
            .map(|c| {
                let (mode, mode_notify) = native.relay_mode().expect("relay mode binding");
                Relay {
                    identity: Identity {
                        endpoint: c.endpoint,
                        unique_id: c.unique_id.clone(),
                        configuration_version: c.configuration_version,
                        published: catalog.current.derived.published_relays.contains(key),
                    },
                    mapping: c.device_type,
                    saved_mode: c.mode,
                    power: native.power().expect("relay power binding"),
                    mode,
                    mode_notify,
                }
            });
        let mut constraints_ready = None;
        let mut constraints = Vec::new();
        let pending = match f.description().kind {
            FunctionKind::AirConditioner { .. } => {
                constraints_ready = Some(f.air_conditioner_constraints_ready());
                if let Some(c) = f.air_conditioner_constraints() {
                    for mode in AirConditionerMode::ALL {
                        if let Some(values) = c.temperatures(mode) {
                            constraints.push(ControlRange {
                                mode,
                                temperatures: values.to_vec(),
                                speeds: c.speeds(mode).unwrap().to_vec(),
                            })
                        }
                    }
                }
                f.pending_air_conditioner_commands()
                    .into_iter()
                    .map(Intent::AirConditioner)
                    .collect()
            }
            FunctionKind::Fan { .. } => f
                .pending_fan_commands()
                .into_iter()
                .map(Intent::Fan)
                .collect(),
            FunctionKind::Heater { .. } => f
                .pending_heater_commands()
                .into_iter()
                .map(Intent::Heater)
                .collect(),
            FunctionKind::Curtain => f
                .pending_curtain_commands()
                .into_iter()
                .map(Intent::Curtain)
                .collect(),
            _ => Vec::new(),
        };
        Self {
            id: key.id.clone(),
            endpoint,
            state: snapshot.state.clone(),
            temperature_source,
            ambient,
            source,
            relay,
            capabilities: Capabilities::from(f.description()),
            native_capabilities: Capabilities::from(&native.description()),
            properties: native.bindings(),
            event: native.motion().map(|m| m.event()),
            arguments: native
                .motion()
                .into_iter()
                .flat_map(|m| m.arguments())
                .map(|a| a.property)
                .collect(),
            mapping_issue: observation.mapping_issue.map(str::to_owned),
            pending,
            constraints_ready,
            constraints,
        }
    }
}
