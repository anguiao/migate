use crate::{
    configuration::{
        self, CommittedConfiguration, Plan, PlanInput, Scope, SourceDevice, SourceFacts,
    },
    matter,
    xiaomi::capability::tests::source::SourceFixture,
};
use serde_json::Value;
use std::collections::BTreeMap;

pub(crate) fn scope(uid: &str, home: &str) -> Scope {
    Scope {
        uid: uid.into(),
        home_id: home.into(),
    }
}

pub(crate) fn native(id: &str, model: &str, instance: Value) -> SourceFixture {
    SourceFixture::new(id, model, instance)
}

pub(crate) fn fixture(id: &str, model: &str, data: &str) -> SourceFixture {
    native(id, model, serde_json::from_str(data).unwrap())
}

pub(crate) fn next(
    current: &CommittedConfiguration,
    scope: Scope,
    natives: Vec<SourceFixture>,
) -> Plan {
    let facts = SourceFacts {
        relay_modes: Default::default(),
        scope: Some(scope),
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
                uuid::Uuid::new_v4().simple().to_string(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    configuration::plan(
        PlanInput {
            current,
            current_derived: &current_derived,
            facts,
            revoked: Default::default(),
            new_identities,
        },
        |functions, battery| matter::fixed_shape_with_battery(functions.iter().copied(), battery),
    )
    .unwrap()
}

pub(crate) fn sensor(id: &str) -> SourceFixture {
    SourceFixture::new(
        id,
        "miaomiaoce.sensor_ht.t6",
        serde_json::from_str(include_str!(
            "../../../tests/fixtures/miot/miaomiaoce-t6.json"
        ))
        .unwrap(),
    )
}
pub(crate) fn without_battery(mut source: SourceFixture) -> SourceFixture {
    source.raw.instance["services"]
        .as_array_mut()
        .unwrap()
        .retain(|service| {
            !service["type"]
                .as_str()
                .unwrap()
                .contains(":service:battery:")
        });
    SourceFixture::new(&source.raw.key.id, &source.raw.model, source.raw.instance)
}
