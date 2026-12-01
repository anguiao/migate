use crate::{
    device::DeviceKey,
    xiaomi::capability::{
        NativeDescription, ParsedDevice, ParsedFunction, tests::source::SourceFixture,
    },
};

fn generic_heater() -> SourceFixture {
    SourceFixture::new(
        "heater",
        "vendor.heater",
        serde_json::from_str(include_str!(
            "../../../../tests/fixtures/miot/yeelink-bhf-light-v13.json"
        ))
        .unwrap(),
    )
}

#[test]
fn function_label_changes_reuse_the_complete_native_bindings() {
    let source = generic_heater();
    let heater = source
        .device()
        .functions()
        .iter()
        .find_map(|function| function.heater())
        .unwrap();
    let description = |label, heater: crate::xiaomi::capability::HeaterBindings| {
        NativeDescription::new(
            source.model().into(),
            source.instance_type().into(),
            ParsedDevice::new(
                DeviceKey::new("xiaomi", "heater"),
                vec![ParsedFunction::heater_control(label, heater)],
                None,
            )
            .unwrap(),
        )
        .unwrap()
    };
    let original = description("Bathroom", heater.clone());
    let renamed = description("Guest bath", heater.clone());
    assert_ne!(original, renamed);
    assert!(original.same_control_as(&renamed));
    assert!(renamed.same_control_as(&original));
    let changed = crate::xiaomi::capability::HeaterBindings::new(
        crate::xiaomi::capability::PropertyBinding { siid: 3, piid: 42 },
        *heater.temperature(),
    )
    .unwrap();
    let changed = description("Bathroom", changed);
    assert!(!original.same_control_as(&changed));
}
