//! Shared configuration fixtures for module tests. Values use the pure
//! configuration model and the real storage boundary.

#![allow(dead_code)]

use crate::xiaomi::capability::tests::source::SourceFixture;

use crate::{
    configuration::{
        self, CommittedConfiguration, CommittedDevice, CommittedFunction, GroupRelation, PlanInput,
        Scope, SourceDevice, SourceFacts,
    },
    device::{DeviceKey, PhysicalDeviceDescription},
    matter,
    storage::Store,
};

pub(crate) fn scope() -> Scope {
    Scope {
        uid: "account".into(),
        home_id: "home".into(),
    }
}

pub(crate) fn unique(id: &str) -> String {
    let value = id.bytes().fold(1_u128, |value, byte| {
        value.wrapping_mul(31).wrapping_add(byte as u128)
    });
    format!("{value:0>32x}")
}

/// One committed identity with the current functions of a description and no
/// native facts (a historical reservation).
pub(crate) fn identity(description: &PhysicalDeviceDescription, endpoint: u16) -> CommittedDevice {
    let functions = description
        .functions()
        .iter()
        .enumerate()
        .map(|(index, function)| CommittedFunction {
            id: function.id.clone(),
            endpoint: endpoint + 1 + index as u16,
        })
        .collect();
    CommittedDevice {
        key: description.key().clone(),
        unique_id: unique(&description.key().id),
        endpoint,
        label: description.label().to_owned(),
        configuration_version: 1,
        functions,
        native: None,
    }
}

pub(crate) fn relation(
    group_did: &str,
    members: &[&str],
    is_physical: bool,
    active: bool,
) -> GroupRelation {
    GroupRelation {
        group_did: group_did.into(),
        record_did: format!("record-{group_did}"),
        model: "vendor.group".into(),
        instance_type: None,
        is_physical,
        active,
        error: None,
        members: members.iter().map(|member| (*member).to_owned()).collect(),
    }
}

pub(crate) fn save(
    store: &Store,
    configuration: &CommittedConfiguration,
) -> CommittedConfiguration {
    let current = store.devices().load_configuration().unwrap();
    let mut configuration = configuration.clone();
    let reserved_max = configuration
        .devices
        .iter()
        .flat_map(|device| {
            std::iter::once(device.endpoint)
                .chain(device.functions.iter().map(|function| function.endpoint))
        })
        .max()
        .unwrap_or(1);
    configuration.max_endpoint = configuration
        .max_endpoint
        .max(reserved_max)
        .max(current.max_endpoint);
    let confirmations = configuration
        .descriptions
        .iter()
        .map(|raw| raw.key.clone())
        .collect();
    store
        .devices()
        .commit_configuration(&current, &configuration, &confirmations, &[], None)
        .unwrap();
    store.devices().load_configuration().unwrap()
}

pub(crate) fn native(id: &str, model: &str, instance: serde_json::Value) -> SourceFixture {
    SourceFixture::new(id, model, instance)
}

/// Plan and commit an empty-to-one configuration for real native facts.
pub(crate) fn planned(store: &Store, natives: Vec<SourceFixture>) -> CommittedConfiguration {
    planned_from(store, CommittedConfiguration::empty(), natives)
}

pub(crate) fn planned_from(
    store: &Store,
    current: CommittedConfiguration,
    natives: Vec<SourceFixture>,
) -> CommittedConfiguration {
    let facts = SourceFacts {
        relay_modes: Default::default(),
        scope: Some(scope()),
        devices: natives
            .into_iter()
            .map(|mut native| {
                native.raw.name = Some(native.model().to_owned());
                SourceDevice {
                    description: native.into(),
                    fresh: true,
                }
            })
            .collect(),
        relations: Vec::new(),
        split_devices: Vec::new(),
    };
    let current_derived = current.derive();
    let new_identities = facts
        .devices
        .iter()
        .filter(|device| {
            current.scope != facts.scope || current.device(&device.description.raw.key).is_none()
        })
        .map(|device| {
            (
                device.description.raw.key.clone(),
                unique(&device.description.raw.key.id),
            )
        })
        .collect();
    let plan = configuration::plan(
        PlanInput {
            current: &current,
            current_derived: &current_derived,
            facts,
            revoked: Default::default(),
            new_identities,
        },
        |functions, battery| matter::fixed_shape_with_battery(functions.iter().copied(), battery),
    )
    .unwrap();
    save(store, &plan.configuration)
}

pub(crate) fn device_key(id: &str) -> DeviceKey {
    DeviceKey::new("xiaomi", id)
}
