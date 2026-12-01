//! Current state bindings persist atomically, independently of live observations.
use super::configuration::{fixture, load, next, raw, save, scope};
use crate::configuration::CommittedConfiguration;
use crate::xiaomi::capability::tests::source::SourceFixture;

#[test]
fn restoring_state_devices_preserves_their_bindings_and_child_endpoints() {
    let samples = [
        (
            "isa.magnet.dw2hl",
            include_str!("../../../tests/fixtures/miot/isa-dw2hl.json"),
            "contact:2:2",
        ),
        (
            "linp.magnet.m1",
            include_str!("../../../tests/fixtures/miot/linp-m1.json"),
            "contact:2:1004",
        ),
        (
            "xiaomi.motion.pir1",
            include_str!("../../../tests/fixtures/miot/xiaomi-pir1.json"),
            "motion:2:1024",
        ),
        (
            "linp.sensor_occupy.hb01",
            include_str!("../../../tests/fixtures/miot/linp-hb01.json"),
            "occupancy:2:1",
        ),
    ];
    let directory = tempfile::tempdir().unwrap();
    let store = crate::storage::Store::open(directory.path()).unwrap();
    let devices = samples
        .iter()
        .map(|(model, text, _)| fixture(model, model, text))
        .collect();
    let planned = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        devices,
    )
    .configuration;
    save(&store, &planned);
    drop(store);

    let reopened = crate::storage::Store::open(directory.path()).unwrap();
    let restored = load(&reopened);
    assert_eq!(restored, planned);
    for (model, _, expected) in samples {
        let key = crate::device::DeviceKey::new("xiaomi", model);
        let entry = restored.device(&key).unwrap();
        let function = entry
            .functions
            .iter()
            .find(|function| function.id == expected)
            .unwrap();
        assert_ne!(function.endpoint, entry.endpoint, "{model}");
    }
    let sources = restored
        .devices
        .iter()
        .map(|entry| SourceFixture::committed(&restored, &entry.key.id))
        .collect();
    let unchanged = next(&restored, scope("account", "home"), sources);
    assert!(!unchanged.changed);
    assert!(!unchanged.rebuild);
}

#[test]
fn partial_motion_configuration_cannot_be_restored_or_published() {
    use super::configuration::corrupt;
    let directory = tempfile::tempdir().unwrap();
    let store = crate::storage::Store::open(directory.path()).unwrap();
    let native = fixture(
        "state",
        "xiaomi.motion.pir1",
        include_str!("../../../tests/fixtures/miot/xiaomi-pir1.json"),
    );
    let planned = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![native],
    )
    .configuration;
    save(&store, &planned);
    let valid: serde_json::Value = serde_json::from_str(&raw(&store)).unwrap();
    for field in ["event", "state", "arguments"] {
        let mut invalid = valid.clone();
        invalid["devices"][0]["native"]["functions"][1]
            .as_object_mut()
            .unwrap()
            .remove(field);
        corrupt(&store, &invalid);
        assert!(store.devices().load_configuration().is_err(), "{field}");
    }
    for (pointer, value) in [
        (
            "/devices/0/native/functions/1/event/siid",
            serde_json::json!(10),
        ),
        (
            "/devices/0/native/functions/1/event/eiid",
            serde_json::json!(0),
        ),
        (
            "/devices/0/native/functions/1/state/mapping/format",
            serde_json::json!("float"),
        ),
    ] {
        let mut invalid = valid.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        corrupt(&store, &invalid);
        assert!(store.devices().load_configuration().is_err(), "{pointer}");
    }
    save(&store, &planned);
    assert_eq!(load(&store), planned);
}

#[test]
fn a_missing_enumeration_mapping_cannot_be_restored_as_native_unknown() {
    use super::configuration::corrupt;
    let directory = tempfile::tempdir().unwrap();
    let store = crate::storage::Store::open(directory.path()).unwrap();
    let native = fixture(
        "state",
        "linp.sensor_occupy.hb01",
        include_str!("../../../tests/fixtures/miot/linp-hb01.json"),
    );
    let planned = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![native],
    )
    .configuration;
    save(&store, &planned);
    let mut invalid: serde_json::Value = serde_json::from_str(&raw(&store)).unwrap();
    invalid["devices"][0]["native"]["functions"][1]["state"]["mapping"]["values"][2]
        .as_object_mut()
        .unwrap()
        .remove("active");
    corrupt(&store, &invalid);
    assert!(store.devices().load_configuration().is_err());
}
