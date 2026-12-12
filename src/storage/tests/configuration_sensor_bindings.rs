use super::configuration::{assert_corruption_preserved, fixture, load, next, save, scope, seed};
use crate::device::{DeviceKey, FunctionKey};

fn key(did: &str, id: &str) -> FunctionKey {
    FunctionKey::new(DeviceKey::new("xiaomi", did), id)
}

#[test]
fn bindings_round_trip_validate_and_survive_temporary_source_loss() {
    let directory = tempfile::tempdir().unwrap();
    let store = crate::storage::Store::open(directory.path()).unwrap();
    let ac = fixture(
        "ac",
        "lumi.acpartner.mcn04",
        include_str!("../../../tests/fixtures/miot/lumi-mcn04-v1.json"),
    );
    let sensor = fixture(
        "sensor",
        "miaomiaoce.sensor_ht.t6",
        include_str!("../../../tests/fixtures/miot/miaomiaoce-t6-v1.json"),
    );
    let mut initial = seed(&store, vec![ac.clone(), sensor.clone()]);
    let target = key("ac", "air-conditioner:3");
    let source = key("sensor", "temperature:3:1001");
    initial
        .sensor_bindings
        .insert(target.clone(), source.clone());
    store.devices().save_settings(&initial).unwrap();
    assert_eq!(load(&store), initial);
    for change in [
        "json_set(settings_json, '$.sensor_bindings[0][0].id', 'missing')",
        "json_set(settings_json, '$.sensor_bindings[0][1].device.id', 'missing')",
        "json_set(settings_json, '$.sensor_bindings[0][1].device.source', '')",
        "json_insert(settings_json, '$.sensor_bindings[#]', json_extract(settings_json, '$.sensor_bindings[0]'))",
        "json_set(settings_json, '$.sensor_bindings[0][1].id', 'humidity:3:1008')",
        "json_set(settings_json, '$.sensor_bindings[0][0]', json_extract(settings_json, '$.sensor_bindings[0][1]'))",
    ] {
        assert_corruption_preserved(
            &store,
            &format!("UPDATE home_configuration SET settings_json = {change}"),
        );
        store.devices().save_settings(&initial).unwrap();
    }

    let withdrawn = next(&initial, scope("account", "home"), vec![ac.clone()]).configuration;
    assert_eq!(withdrawn.sensor_bindings, initial.sensor_bindings);
    save(&store, &withdrawn);
    assert_eq!(load(&store), withdrawn);
    let restored = next(&withdrawn, scope("account", "home"), vec![ac, sensor]).configuration;
    assert_eq!(restored.sensor_bindings, initial.sensor_bindings);
    assert_eq!(
        restored
            .device(&key("ac", "air-conditioner:3").device)
            .unwrap()
            .functions,
        initial
            .device(&key("ac", "air-conditioner:3").device)
            .unwrap()
            .functions
    );
    assert!(
        next(&restored, scope("another-account", "home"), vec![])
            .configuration
            .sensor_bindings
            .is_empty()
    );
    assert!(
        next(&restored, scope("account", "another-home"), vec![])
            .configuration
            .sensor_bindings
            .is_empty()
    );
}
