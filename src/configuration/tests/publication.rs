use super::support::{fixture, next, scope, sensor};
use crate::{
    configuration::CommittedConfiguration, xiaomi::capability::tests::source::SourceFixture,
};
#[test]
fn adding_a_curtain_preserves_the_existing_outlet_identity() {
    let outlet = fixture(
        "outlet",
        "cuco.plug.v3",
        include_str!("../../../tests/fixtures/miot/cuco-v3-v2.json"),
    );
    let mut old = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![outlet.clone()],
    )
    .configuration;
    old.devices[0].label = "Desk".into();
    let curtain = fixture(
        "curtain",
        "xiaomi.curtain.acn010",
        include_str!("../../../tests/fixtures/miot/xiaomi-acn010-v1.json"),
    );
    let planned = next(&old, scope("account", "home"), vec![outlet, curtain]).configuration;
    let restored_outlet = planned
        .devices
        .iter()
        .find(|device| device.key.id == "outlet")
        .unwrap();
    assert_eq!(restored_outlet, &old.devices[0]);
    let restored_curtain = planned
        .devices
        .iter()
        .find(|device| device.key.id == "curtain")
        .unwrap();
    assert_ne!(restored_curtain.endpoint, restored_outlet.endpoint);
    assert_ne!(restored_curtain.unique_id, restored_outlet.unique_id);
}

#[test]
fn sensor_metadata_only_changes_reuse_runtime() {
    let original = sensor("sensor");
    let mut planned = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![original.clone()],
    )
    .configuration;
    planned.descriptions[0].name = Some("Old room name".into());
    let plan = next(&planned, scope("account", "home"), vec![original]);
    assert!(plan.changed);
    assert!(!plan.rebuild);
    assert_eq!(
        plan.operations[0].kind,
        crate::configuration::OperationKind::Reused
    );
    assert_eq!(
        plan.configuration.devices[0].functions,
        planned.devices[0].functions
    );
}

#[test]
fn recognizing_battery_changes_the_published_shape_not_the_sensor_identity() {
    let with_battery = sensor("sensor");
    let without_battery =
        with_battery.previously_recognized(&["temperature:3:1001", "humidity:3:1008"], false);
    let first = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![without_battery],
    )
    .configuration;
    let old = first.devices[0].clone();
    let plan = next(&first, scope("account", "home"), vec![with_battery]);
    assert!(plan.rebuild);
    assert_eq!(
        plan.operations[0].kind,
        crate::configuration::OperationKind::ReplacedNative
    );
    assert_eq!(plan.configuration.devices[0].key, old.key);
    assert_eq!(plan.configuration.devices[0].unique_id, old.unique_id);
    assert_eq!(plan.configuration.devices[0].endpoint, old.endpoint);
    assert_eq!(plan.configuration.devices[0].functions, old.functions);
    assert_eq!(plan.configuration.devices[0].configuration_version, 2);
    assert_eq!(plan.configuration.root_version, first.root_version + 1);
}

#[test]
fn changing_only_the_battery_diagnostic_reuses_the_published_device() {
    let native = fixture(
        "sensor",
        "lumi.sensor_ht.gl02",
        include_str!("../../../tests/fixtures/miot/lumi-gl02-v1.json"),
    );
    let diagnostic_only = crate::xiaomi::capability::NativeDescription::new(
        native.model().into(),
        native.instance_type().into(),
        crate::xiaomi::capability::ParsedDevice::from_parts(
            native.device().key().clone(),
            native.device().functions().to_vec(),
            None,
            None,
            Some("battery capability not declared".into()),
            native.device().recognition().clone(),
        )
        .unwrap(),
    )
    .unwrap();
    let diagnostic_only = SourceFixture {
        raw: native.raw.clone(),
        native: diagnostic_only,
    };
    let planned = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![native],
    )
    .configuration;
    let plan = next(&planned, scope("account", "home"), vec![diagnostic_only]);
    assert!(plan.changed);
    assert!(!plan.rebuild);
    assert_eq!(
        plan.operations[0].kind,
        crate::configuration::OperationKind::Reused
    );
}

#[test]
fn recognizing_occupancy_preserves_existing_child_endpoints() {
    let full = fixture(
        "sensor",
        "linp.sensor_occupy.hb01",
        include_str!("../../../tests/fixtures/miot/linp-hb01-v3.json"),
    );
    let light_level = full.previously_recognized(&["illuminance:2:5"], false);
    let initial = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![light_level],
    )
    .configuration;
    let old = &initial.devices[0];
    assert_ne!(old.functions[0].endpoint, old.endpoint);
    let plan = next(&initial, scope("account", "home"), vec![full]);
    assert!(plan.rebuild);
    let converted = plan.configuration;
    let current = &converted.devices[0];
    assert_eq!(current.unique_id, old.unique_id);
    assert_eq!(current.endpoint, old.endpoint);
    assert_eq!(current.label, old.label);
    assert!(
        current
            .functions
            .iter()
            .all(|function| function.endpoint != current.endpoint)
    );
    assert_eq!(current.functions[0].endpoint, old.functions[0].endpoint);
    assert_eq!(current.functions.len(), 2);
    assert_eq!(current.functions[1].id, "occupancy:2:1");
    assert_eq!(current.functions[1].endpoint, initial.max_endpoint + 1);
}

#[test]
fn new_description_and_version_keep_identity_names_and_endpoints() {
    let [before, after] = SourceFixture::strip6("light");
    let mut original = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![before],
    )
    .configuration;
    original.devices[0].label = "Saved light".into();
    let plan = next(&original, scope("account", "home"), vec![after]);
    assert!(plan.rebuild);
    assert_eq!(
        plan.configuration.devices[0].configuration_version,
        original.devices[0].configuration_version + 1
    );
    assert_eq!(plan.configuration.root_version, original.root_version + 1);
    let (before, after) = (&original.devices[0], &plan.configuration.devices[0]);
    assert_eq!(after.unique_id, before.unique_id);
    assert_eq!(after.label, before.label);
    assert_eq!(after.endpoint, before.endpoint);
    assert_eq!(after.functions, before.functions);
}
