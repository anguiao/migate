//! Pure planning: explicit operations, versions, rebuild cause and the
//! complete next derived graph.

use super::{
    CommittedConfiguration, CommittedDevice, CommittedFunction, DerivedConfiguration,
    OperationKind, Plan, PlanError, PlanInput, PlanOperation, RelayChannel, RelayType, SplitDevice,
    Withdrawal, default_device_label, import_label,
};
use crate::device::{DeviceKey, FunctionDescription, FunctionKey, FunctionKind};
use crate::xiaomi::capability::RawDescription;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

/// Derive the final candidate once, then compare its publication through the
/// caller's pure projection of visible functions and shared battery capability.
pub(crate) fn plan<Shape: PartialEq>(
    input: PlanInput<'_>,
    shape: impl Fn(&[&FunctionDescription], bool) -> Shape,
) -> Result<Plan, PlanError> {
    let PlanInput {
        current,
        current_derived,
        mut facts,
        mut new_identities,
    } = input;
    let Some(scope) = facts.scope else {
        return Err(PlanError::InvalidInput("The current home scope is missing"));
    };
    let same_scope = current.scope.as_ref() == Some(&scope);
    let retained_admissions = current
        .descriptions
        .iter()
        .map(|raw| &raw.key)
        .collect::<BTreeSet<_>>();
    facts.devices.retain(|device| {
        let key = &device.description.raw.key;
        device.fresh || (same_scope && retained_admissions.contains(key))
    });
    let confirmed_admissions = facts
        .devices
        .iter()
        .filter(|device| device.fresh)
        .map(|device| device.description.raw.key.clone())
        .collect();
    // Equivalent directory reordering must not change the committed configuration.
    facts
        .devices
        .sort_by(|a, b| a.description.raw.key.cmp(&b.description.raw.key));
    facts
        .relations
        .sort_by(|a, b| a.group_did.cmp(&b.group_did));
    for relation in &mut facts.relations {
        relation.members.sort();
        relation.members.dedup();
    }
    facts.split_devices.sort_by(|a, b| a.did.cmp(&b.did));
    let mut identities = current
        .devices
        .iter()
        .filter(|_| same_scope)
        .cloned()
        .map(|device| (device.key.clone(), device))
        .collect::<BTreeMap<_, _>>();
    let mut allocator = Allocator {
        max_endpoint: current.max_endpoint,
    };
    let mut next_devices = Vec::new();

    let mut descriptions = Vec::new();
    for source in facts.devices {
        let raw = source.description.raw;
        let Some(native) = source.description.native else {
            descriptions.push(raw);
            continue;
        };
        let key = raw.key.clone();
        let device = match identities.remove(&key) {
            Some(previous) => {
                let mut device = previous;
                for function in native.device().functions() {
                    if !device
                        .functions
                        .iter()
                        .any(|entry| entry.id == function.id())
                    {
                        let endpoint = allocator.allocate(&key)?;
                        device.functions.push(CommittedFunction {
                            id: function.id().to_owned(),
                            endpoint,
                        });
                    }
                }
                device.native = Some(native);
                device
            }
            None => {
                let unique_id = new_identities
                    .remove(&key)
                    .ok_or_else(|| PlanError::MissingIdentity { key: key.clone() })?;
                let endpoint = allocator.allocate(&key)?;
                let mut functions = Vec::new();
                for function in native.device().functions() {
                    let endpoint = allocator.allocate(&key)?;
                    functions.push(CommittedFunction {
                        id: function.id().to_owned(),
                        endpoint,
                    });
                }
                CommittedDevice {
                    key: key.clone(),
                    unique_id,
                    endpoint,
                    label: device_label(&raw),
                    configuration_version: 1,
                    functions,
                    native: Some(native),
                }
            }
        };
        next_devices.push(device);
        descriptions.push(raw);
    }

    // Identities absent from the current filtered facts lose their current
    // native facts but keep their reservation, name and version.
    for mut device in identities.into_values() {
        device.native = None;
        next_devices.push(device);
    }
    next_devices.sort_by(|a, b| a.key.cmp(&b.key));

    let (sensor_bindings, mut relay_channels) = if same_scope {
        (
            current.sensor_bindings.clone(),
            current.relay_channels.clone(),
        )
    } else {
        (BTreeMap::new(), Vec::new())
    };
    for device in &next_devices {
        let Some(native) = &device.native else {
            continue;
        };
        let relays = native
            .device()
            .functions()
            .iter()
            .filter(|function| function.kind() == FunctionKind::Relay);
        let mut panel = None;
        for function in relays {
            let key = FunctionKey::new(device.key.clone(), function.id());
            if let Some(channel) = relay_channels
                .iter_mut()
                .find(|channel| channel.scope == scope && channel.key == key)
            {
                if let Some(mode) = facts.relay_modes.get(&key) {
                    channel.mode = Some(*mode);
                }
                continue;
            }
            let endpoint = device
                .functions
                .iter()
                .find(|item| item.id == key.id)
                .unwrap()
                .endpoint;
            let (panel_label, multi_key) = panel.get_or_insert_with(|| {
                let raw = descriptions
                    .iter()
                    .find(|raw| raw.key == device.key)
                    .unwrap();
                (device_label(raw), raw.has_multiple_relay_services())
            });
            let siid = function.power().unwrap().siid;
            let label = if *multi_key {
                facts
                    .split_devices
                    .iter()
                    .find(|split| split.parent_did == device.key.id && split.siid == siid)
                    .and_then(|split| split.name.as_deref())
                    .filter(|name| !name.trim().is_empty())
                    .map(import_label)
                    .unwrap_or_else(|| relay_fallback_label(panel_label, siid))
            } else {
                panel_label.clone()
            };
            let mut hash = Sha256::new();
            for part in [&device.unique_id, &scope.uid, &scope.home_id, &key.id] {
                hash.update((part.len() as u64).to_be_bytes());
                hash.update(part.as_bytes());
            }
            let digest = hash.finalize();
            let unique_id = uuid::Uuid::from_bytes(digest[..16].try_into().unwrap())
                .simple()
                .to_string();
            relay_channels.push(RelayChannel {
                scope: scope.clone(),
                key: key.clone(),
                endpoint,
                unique_id,
                label,
                configuration_version: 1,
                mode: facts.relay_modes.get(&key).copied(),
                device_type: RelayType::Switch,
            });
        }
    }
    relay_channels.sort_by(|a, b| a.key.cmp(&b.key));
    let configuration = CommittedConfiguration {
        scope: Some(scope),
        waiting_for_home: false,
        root_version: current.root_version,
        max_endpoint: allocator.max_endpoint,
        devices: next_devices,
        descriptions,
        groups: facts.relations,
        split_devices: facts.split_devices,
        relay_channels,
        sensor_bindings,
    };
    finish(
        current,
        current_derived,
        configuration,
        confirmed_admissions,
        shape,
    )
}

pub(crate) fn withdraw<Shape: PartialEq>(
    current: Rc<CommittedConfiguration>,
    current_derived: &DerivedConfiguration,
    withdrawals: &BTreeMap<DeviceKey, Withdrawal>,
    split_devices: Option<Vec<SplitDevice>>,
    shape: impl Fn(&[&FunctionDescription], bool) -> Shape,
) -> Result<Plan, PlanError> {
    let removed = |key: &DeviceKey| matches!(withdrawals.get(key), Some(Withdrawal::Removed));
    let mut next = (*current).clone();
    next.waiting_for_home = false;
    next.descriptions
        .retain(|raw| !withdrawals.contains_key(&raw.key));
    next.devices.retain(|device| !removed(&device.key));
    for device in &mut next.devices {
        if withdrawals.contains_key(&device.key) {
            device.native = None;
        }
    }
    next.relay_channels
        .retain(|relay| !removed(&relay.key.device));
    next.sensor_bindings
        .retain(|target, sensor| !removed(&target.device) && !removed(&sensor.device));
    next.groups.retain_mut(|group| {
        match withdrawals.get(&DeviceKey::new("xiaomi", &group.group_did)) {
            Some(Withdrawal::Removed) => return false,
            Some(Withdrawal::Deactivated(Some(relation))) => *group = relation.clone(),
            _ => {}
        }
        true
    });
    if let Some(split_devices) = split_devices {
        next.split_devices = split_devices;
    }
    finish(current, current_derived, next, BTreeSet::new(), shape)
}

fn finish<Shape: PartialEq>(
    current: Rc<CommittedConfiguration>,
    current_derived: &DerivedConfiguration,
    mut configuration: CommittedConfiguration,
    confirmed_admissions: BTreeSet<DeviceKey>,
    shape: impl Fn(&[&FunctionDescription], bool) -> Shape,
) -> Result<Plan, PlanError> {
    let same_scope = current.scope == configuration.scope;
    let derived = configuration.derive();
    let mut root_changed = (!same_scope
        && (!current_derived.published.is_empty()
            || !derived.published.is_empty()
            || !current_derived.published_relays.is_empty()
            || !derived.published_relays.is_empty()))
        || current_derived.published != derived.published
        || current_derived.published_relays != derived.published_relays;
    for channel in &mut configuration.relay_channels {
        if let Some(previous) = current
            .relay_channels
            .iter()
            .find(|old| old.scope == channel.scope && old.key == channel.key)
        {
            let old_visible = current.scope.as_ref() == Some(&channel.scope)
                && current_derived.published_relays.contains(&channel.key);
            let new_visible = configuration.scope.as_ref() == Some(&channel.scope)
                && derived.published_relays.contains(&channel.key);
            if old_visible != new_visible {
                channel.configuration_version = previous
                    .configuration_version
                    .checked_add(1)
                    .ok_or_else(|| PlanError::VersionExhausted {
                        key: channel.key.device.clone(),
                    })?;
            }
        }
    }
    for device in &mut configuration.devices {
        if !same_scope || current.device(&device.key).is_none() {
            continue;
        }
        let old_pub = current_derived.published.contains(&device.key);
        let new_pub = derived.published.contains(&device.key);
        let shape_changed = if old_pub && new_pub {
            let before = shape(
                &current_derived.visible_functions(&device.key),
                current_derived.served[&device.key]
                    .description
                    .has_battery(),
            );
            let after = shape(
                &derived.visible_functions(&device.key),
                derived.served[&device.key].description.has_battery(),
            );
            if before != after {
                root_changed = true;
                true
            } else {
                false
            }
        } else {
            false
        };
        if old_pub != new_pub || shape_changed {
            device.configuration_version =
                device.configuration_version.checked_add(1).ok_or_else(|| {
                    PlanError::VersionExhausted {
                        key: device.key.clone(),
                    }
                })?;
        }
    }
    if root_changed {
        configuration.root_version =
            configuration
                .root_version
                .checked_add(1)
                .ok_or(PlanError::InvalidInput(
                    "Root configuration version is exhausted",
                ))?;
    }

    // A saved home awaiting a new match has no installed sources. Its saved
    // graph still supplies the baseline for publication versions above.
    let inactive = DerivedConfiguration::default();
    let serving = if current.waiting_for_home {
        &inactive
    } else {
        current_derived
    };
    let operations = operations(&current, serving, &derived, &configuration, !same_scope);
    let instances_changed = operations
        .iter()
        .any(|operation| !matches!(operation.kind, OperationKind::Reused));
    let rebuild = !same_scope
        || current_derived.published != derived.published
        || current_derived.published_relays != derived.published_relays
        || current_derived.rules != derived.rules
        || instances_changed;
    let changed = configuration != *current;
    Ok(Plan {
        baseline: current,
        configuration,
        derived: Rc::new(derived),
        operations,
        confirmed_admissions,
        rebuild,
        changed,
    })
}

fn relay_fallback_label(panel: &str, siid: u32) -> String {
    let suffix = format!(" ({siid})");
    let mut end = panel.len().min(32 - suffix.len());
    while !panel.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}", &panel[..end])
}

fn device_label(raw: &RawDescription) -> String {
    raw.name
        .as_deref()
        .map(import_label)
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| default_device_label(&raw.model, &raw.key.id))
}

fn operations(
    current: &CommittedConfiguration,
    current_derived: &DerivedConfiguration,
    derived: &DerivedConfiguration,
    configuration: &CommittedConfiguration,
    scope_changed: bool,
) -> Vec<PlanOperation> {
    let mut operations = Vec::new();
    for device in &configuration.devices {
        let Some(after) = &device.native else {
            continue;
        };
        if !derived.served.contains_key(&device.key) {
            continue;
        }
        let kind = match current.device(&device.key) {
            None => OperationKind::Added,
            Some(previous) => match &previous.native {
                None => OperationKind::Added,
                Some(_) if !current_derived.served.contains_key(&device.key) => {
                    OperationKind::Added
                }
                Some(before) if !before.same_control_as(after) => OperationKind::ReplacedNative,
                Some(_) if scope_changed => OperationKind::ReplacedAuthority,
                Some(_) => {
                    let before = &current_derived.served[&device.key].description;
                    let after = &derived.served[&device.key].description;
                    if before.functions() != after.functions() {
                        OperationKind::ReplacedLogical
                    } else {
                        OperationKind::Reused
                    }
                }
            },
        };
        operations.push(PlanOperation {
            key: device.key.clone(),
            kind,
        });
    }
    for key in current_derived
        .served
        .keys()
        .filter(|key| !derived.served.contains_key(*key))
    {
        operations.push(PlanOperation {
            key: key.clone(),
            kind: OperationKind::Removed,
        });
    }
    operations.sort_by(|a, b| a.key.cmp(&b.key));
    operations
}

struct Allocator {
    max_endpoint: u16,
}

impl Allocator {
    fn allocate(&mut self, key: &DeviceKey) -> Result<u16, PlanError> {
        if self.max_endpoint >= 65534 {
            return Err(PlanError::EndpointExhausted { key: key.clone() });
        }
        self.max_endpoint += 1;
        Ok(self.max_endpoint)
    }
}
