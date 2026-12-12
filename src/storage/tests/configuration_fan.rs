use super::configuration::{fixture, load, next, save, scope};
use crate::xiaomi::capability::tests::source::SourceFixture;
use crate::{
    configuration::CommittedConfiguration,
    device::{DeviceKey, PhysicalDevice, Power},
};

#[test]
fn fan_configuration_restores_shape_identity_and_unknown_state() {
    for (model, data, swing) in [
        (
            "dmaker.fan.p5c",
            include_str!("../../../tests/fixtures/miot/dmaker-p5c-v1.json"),
            true,
        ),
        (
            "opple.fan.fan",
            include_str!("../../../tests/fixtures/miot/opple-fan-v1.json"),
            false,
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::storage::Store::open(directory.path()).unwrap();
        let native = SourceFixture::new("fan", model, serde_json::from_str(data).unwrap());
        let planned = next(
            &CommittedConfiguration::empty(),
            scope("account", "home"),
            vec![native],
        )
        .configuration;
        save(&store, &planned);
        drop(store);
        let reopened = crate::storage::Store::open(directory.path()).unwrap();
        let restored = load(&reopened);
        assert_eq!(restored, planned);
        let entry = &restored.devices[0];
        assert_eq!(
            entry.native.as_ref().unwrap().device().functions()[0]
                .fan()
                .unwrap()
                .swing()
                .is_some(),
            swing
        );
        assert_ne!(entry.functions[0].endpoint, entry.endpoint);
        let unchanged = next(
            &restored,
            scope("account", "home"),
            vec![SourceFixture::committed(&restored, &entry.key.id)],
        );
        assert!(!unchanged.changed && !unchanged.rebuild);
        let (physical, _) = PhysicalDevice::new(
            restored.derive().served[&DeviceKey::new("xiaomi", "fan")]
                .description
                .clone(),
        );
        let snapshot = physical.functions()[0].snapshot();
        assert_eq!(snapshot.power(), Some(Power::Unknown));
        assert_eq!(snapshot.fan().unwrap().speed.value, None);
    }
}

#[test]
fn fan_stored_bindings_are_validated() {
    use super::configuration::{native_document, set_native_with_matching_metadata};
    let directory = tempfile::tempdir().unwrap();
    let store = crate::storage::Store::open(directory.path()).unwrap();
    let fan = fixture(
        "fan",
        "dmaker.fan.p5c",
        include_str!("../../../tests/fixtures/miot/dmaker-p5c-v1.json"),
    );
    let planned = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![fan],
    )
    .configuration;
    save(&store, &planned);
    let valid: serde_json::Value = native_document(&store, "fan");
    for (pointer, value) in [
        ("/functions/0/mode/straight", serde_json::json!(3)),
        ("/functions/0/mode/values", serde_json::json!([0, 0])),
        ("/functions/0/speed/format", serde_json::json!("float")),
        ("/functions/0/speed/property/piid", serde_json::json!(0)),
        ("/functions/0/speed/encoding/max", serde_json::json!(50)),
        ("/functions/0/mode/property/siid", serde_json::json!(40)),
        ("/model", serde_json::json!("cuco.plug.v3")),
        (
            "/instance_type",
            serde_json::json!("urn:miot-spec-v2:device:fan:0000A005:other-vendor:1"),
        ),
    ] {
        let mut invalid = valid.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        set_native_with_matching_metadata(&store, "fan", &invalid);
        assert!(store.devices().load_configuration().is_err(), "{pointer}");
    }
}

#[test]
fn generic_fan_encodings_round_trip_and_invalid_mapping_is_rejected() {
    use super::configuration::{native, native_document, set_native_document};
    use serde_json::json;
    for (shape, expected, invalid_mapping) in [
        (
            json!({"value-range": [10, 30, 10]}),
            20,
            json!({"kind":"range","min":10,"max":30,"step":0}),
        ),
        (
            json!({"value-list": [
                {"value": 42, "description": "Level3"},
                {"value": 0, "description": "Level1"},
                {"value": 7, "description": "Level2"}
            ]}),
            7,
            json!({"kind":"discrete","values":[0,0]}),
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::storage::Store::open(directory.path()).unwrap();
        let mut speed = json!({"iid": 2, "type": "urn:miot-spec-v2:property:fan-level:00000016:example-fan:1", "format": "uint8", "access": ["read", "write", "notify"]});
        speed
            .as_object_mut()
            .unwrap()
            .extend(shape.as_object().unwrap().clone());
        let description = json!({
            "type": "urn:miot-spec-v2:device:fan:0000A005:example-fan:1",
            "services": [{"iid": 2, "type": "urn:miot-spec-v2:service:fan:00007808:example-fan:1", "properties": [
                {"iid": 1, "type": "urn:miot-spec-v2:property:on:00000006:example-fan:1", "format": "bool", "access": ["read", "write", "notify"]}, speed
            ]}]
        });
        let fan = native("fan", "example.fan.model", description);
        let planned = next(
            &CommittedConfiguration::empty(),
            scope("account", "home"),
            vec![fan],
        )
        .configuration;
        save(&store, &planned);
        let restored = load(&store);
        assert_eq!(restored, planned);
        let binding = restored.devices[0]
            .native
            .as_ref()
            .unwrap()
            .device()
            .functions()[0]
            .fan()
            .unwrap();
        assert!(binding.mode().is_none());
        assert_eq!(binding.speed().count(), 3);
        assert_eq!(binding.speed().encode(2), expected);
        assert_eq!(binding.speed().read_value(&json!(expected)).unwrap(), 2);
        let valid: serde_json::Value = native_document(&store, "fan");
        for (pointer, value) in [
            ("/functions/0/speed/encoding", invalid_mapping),
            ("/functions/0/speed/property/siid", json!(9)),
        ] {
            let mut invalid = valid.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            set_native_document(&store, "fan", &invalid);
            assert!(store.devices().load_configuration().is_err(), "{pointer}");
        }
    }
}
