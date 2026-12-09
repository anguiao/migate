use super::{
    configuration::{fixture, load, next, save, scope, seed},
    database::open_database,
};
use crate::device::{DeviceKey, FunctionKey};
use diesel::connection::SimpleConnection;

fn key(did: &str, id: &str) -> FunctionKey {
    FunctionKey::new(DeviceKey::new("xiaomi", did), id)
}

#[test]
fn bindings_round_trip_validate_and_survive_withdrawal_of_the_source() {
    let directory = tempfile::tempdir().unwrap();
    let store = crate::storage::Store::open(directory.path()).unwrap();
    let ac = fixture(
        "ac",
        "lumi.acpartner.mcn04",
        include_str!("../../../tests/fixtures/miot/lumi-mcn04.json"),
    );
    let sensor = fixture(
        "sensor",
        "miaomiaoce.sensor_ht.t6",
        include_str!("../../../tests/fixtures/miot/miaomiaoce-t6.json"),
    );
    let mut initial = seed(&store, vec![ac.clone(), sensor.clone()]);
    initial.sensor_bindings.insert(
        key("ac", "air-conditioner:3"),
        key("sensor", "temperature:3:1001"),
    );
    save(&store, &initial);
    assert_eq!(load(&store), initial);
    let mut db = open_database(store.path());
    db.batch_execute("PRAGMA foreign_keys = ON").unwrap();
    for sql in [
        "UPDATE sensor_binding SET target_function_id = 'missing'",
        "UPDATE sensor_binding SET sensor_device_id = 'missing'",
        "UPDATE sensor_binding SET sensor_source = ''",
        "INSERT INTO sensor_binding SELECT * FROM sensor_binding",
    ] {
        assert!(db.batch_execute(sql).is_err(), "{sql}");
    }
    db.batch_execute("UPDATE sensor_binding SET sensor_function_id = 'humidity:3:1008'")
        .unwrap();
    assert!(store.devices().load_configuration().is_err());
    db.batch_execute(
        "UPDATE sensor_binding SET sensor_function_id = 'temperature:3:1001',
         target_device_id = 'sensor', target_function_id = 'temperature:3:1001'",
    )
    .unwrap();
    assert!(store.devices().load_configuration().is_err());
    db.batch_execute(
        "UPDATE sensor_binding SET target_device_id = 'ac', target_function_id = 'air-conditioner:3'",
    ).unwrap();
    assert_eq!(load(&store), initial);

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
