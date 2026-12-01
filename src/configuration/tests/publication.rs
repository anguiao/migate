use super::support::{fixture, native, next, scope, sensor, without_battery};
use crate::{
    configuration::CommittedConfiguration, xiaomi::capability::tests::source::SourceFixture,
};
use serde_json::{Value, json};

const CEILING: &str = include_str!("../../../tests/fixtures/miot/xiaomi-light-ceil04.json");

#[test]
fn adding_a_curtain_preserves_the_existing_outlet_identity() {
    let outlet = fixture(
        "outlet",
        "cuco.plug.v3",
        include_str!("../../../tests/fixtures/miot/outlet.json"),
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
        include_str!("../../../tests/fixtures/miot/xiaomi-acn010.json"),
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
fn curtain_step_changes_replace_native_bindings_without_changing_publication_shape() {
    let text = include_str!("../../../tests/fixtures/miot/xiaomi-acn010.json");
    let original = fixture("curtain", "xiaomi.curtain.acn010", text);
    let current = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![original.clone()],
    )
    .configuration;
    let mut instance: serde_json::Value = serde_json::from_str(text).unwrap();
    instance["services"][1]["properties"][3]["value-range"] = serde_json::json!([0, 100, 5]);
    let updated = native("curtain", "xiaomi.curtain.acn010", instance);
    assert!(!original.same_control_as(&updated));
    let plan = next(&current, scope("account", "home"), vec![updated]);
    assert!(plan.rebuild);
    assert_eq!(
        plan.operations[0].kind,
        crate::configuration::OperationKind::ReplacedNative
    );
    assert_eq!(plan.configuration.root_version, current.root_version);
    assert_eq!(
        plan.configuration.devices[0].configuration_version,
        current.devices[0].configuration_version
    );
    assert_eq!(
        plan.configuration.devices[0].unique_id,
        current.devices[0].unique_id
    );
    assert_eq!(
        plan.configuration.devices[0].functions,
        current.devices[0].functions
    );
}

#[test]
fn sensor_metadata_only_changes_reuse_runtime() {
    let original = sensor("sensor");
    let planned = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![original.clone()],
    )
    .configuration;
    let mut instance: Value = original.raw.instance.clone();
    instance["type"] = json!("urn:miot-spec-v2:device:air-conditioner:0000A004:example:1");
    let changed = SourceFixture::new("sensor", original.model(), instance);
    let plan = next(&planned, scope("account", "home"), vec![changed]);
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
fn a_sensor_range_change_is_a_publish_shape_change_but_keeps_its_identity() {
    let original = sensor("sensor");
    let first = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![original.clone()],
    )
    .configuration;
    let old = first.devices[0].clone();
    assert_eq!(old.configuration_version, 1);
    // The first publication changes the empty root picture and bumps it once.
    assert_eq!(first.root_version, 2);

    let mut instance = original.raw.instance.clone();
    instance["services"][2]["properties"][0]["value-range"] = json!([-20, 80, 0.1]);
    let changed = SourceFixture::new("sensor", original.model(), instance);
    let plan = next(&first, scope("account", "home"), vec![changed]);
    assert!(plan.rebuild);
    assert_eq!(
        plan.operations[0].kind,
        crate::configuration::OperationKind::ReplacedNative
    );
    let planned = plan.configuration;
    assert_eq!(planned.devices[0].key, old.key);
    assert_eq!(planned.devices[0].unique_id, old.unique_id);
    assert_eq!(planned.devices[0].endpoint, old.endpoint);
    assert_eq!(planned.devices[0].functions, old.functions);
    assert_eq!(planned.devices[0].configuration_version, 2);
    assert_eq!(planned.root_version, 3);
    assert_eq!(
        planned.devices[0]
            .native
            .as_ref()
            .unwrap()
            .device()
            .functions()[0]
            .measurement()
            .unwrap()
            .range()
            .max(),
        80.0
    );
}

#[test]
fn measurement_and_battery_steps_update_the_source_without_replacing_runtime() {
    let original = sensor("sensor");
    let first = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![original.clone()],
    )
    .configuration;
    let root = first.root_version;

    let mut instance: Value = original.raw.instance.clone();
    for service in instance["services"].as_array_mut().unwrap() {
        for property in service["properties"].as_array_mut().unwrap() {
            if let Some(range) = property["value-range"].as_array_mut() {
                range[2] = json!(0.01);
            }
        }
    }
    let changed = SourceFixture::new("sensor", original.model(), instance);
    let plan = next(&first, scope("account", "home"), vec![changed]);
    assert!(plan.changed);
    assert_eq!(plan.configuration.devices, first.devices);
    assert!(!plan.rebuild);
    assert_eq!(
        plan.operations[0].kind,
        crate::configuration::OperationKind::Reused
    );
    assert_eq!(plan.configuration.root_version, root);
    assert_eq!(
        plan.configuration.devices[0].configuration_version,
        first.devices[0].configuration_version
    );
}

#[test]
fn adding_battery_changes_the_published_shape_not_the_sensor_identity() {
    let with_battery = sensor("sensor");
    let without_battery = without_battery(with_battery.clone());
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
    let native = without_battery(sensor("sensor"));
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
fn adding_state_preserves_existing_child_endpoints() {
    let outlet = fixture(
        "mixed",
        "cuco.plug.v3",
        include_str!("../../../tests/fixtures/miot/outlet.json"),
    );
    let contact = fixture(
        "mixed",
        "isa.magnet.dw2hl",
        include_str!("../../../tests/fixtures/miot/isa-dw2hl.json"),
    );
    let occupancy = fixture(
        "mixed",
        "izq.sensor_occupy.trio",
        include_str!("../../../tests/fixtures/miot/izq-trio.json"),
    );
    let initial = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![outlet.clone()],
    )
    .configuration;
    let old = &initial.devices[0];
    assert_ne!(old.functions[0].endpoint, old.endpoint);
    let mixed = |extra: bool| {
        let mut instance = outlet.raw.instance.clone();
        let mut contact = contact.raw.instance["services"][1].clone();
        contact["iid"] = json!(49);
        instance["services"].as_array_mut().unwrap().push(contact);
        if extra {
            let mut occupancy = occupancy.raw.instance["services"][1].clone();
            occupancy["iid"] = json!(50);
            instance["services"].as_array_mut().unwrap().push(occupancy);
        }
        SourceFixture::new("mixed", outlet.model(), instance)
    };
    let plan = next(&initial, scope("account", "home"), vec![mixed(false)]);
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
    let plan = next(&converted, scope("account", "home"), vec![mixed(true)]);
    assert!(plan.rebuild);
    assert_eq!(
        &plan.configuration.devices[0].functions[..2],
        &current.functions[..]
    );
}

#[test]
fn new_description_and_version_keep_identity_names_and_endpoints() {
    let mut original = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![fixture("light", "xiaomi.light.ceil04", CEILING)],
    )
    .configuration;
    original.devices[0].label = "Saved light".into();
    let mut instance: Value = serde_json::from_str(CEILING).unwrap();
    instance["type"] = json!("urn:miot-spec-v2:device:light:0000A001:xiaomi-ceil04:2");
    for property in instance["services"][1]["properties"]
        .as_array_mut()
        .unwrap()
    {
        if property["type"]
            .as_str()
            .unwrap()
            .contains(":color-temperature:")
        {
            property["value-range"][1] = json!(5600);
        }
    }
    let plan = next(
        &original,
        scope("account", "home"),
        vec![native("light", "xiaomi.light.ceil04", instance)],
    );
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
