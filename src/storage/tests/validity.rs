//! Native model and private JSON boundary rejection tests. Values must pass
//! the same constructors as the network boundary; corrupted records fail the
//! load without being repaired.

use super::{
    configuration::{
        assert_corruption_preserved, native_document, set_native_document,
        set_native_with_matching_metadata,
    },
    database::open_database,
    fixtures::{native, planned, save},
};
use crate::storage::Store;
use diesel::connection::SimpleConnection;
use serde_json::{Value, json};

const OUTLET: &str = include_str!("../../../tests/fixtures/miot/outlet.json");
const MULTI: &str = include_str!("../../../tests/fixtures/miot/cuco-cp7pd.json");
const CEILING: &str = include_str!("../../../tests/fixtures/miot/xiaomi-light-ceil04.json");

fn outlet(store: &Store) {
    planned(
        store,
        vec![native(
            "outlet",
            "cuco.plug.v3",
            serde_json::from_str(OUTLET).unwrap(),
        )],
    );
}

fn outlet_and_light(store: &Store) {
    planned(
        store,
        vec![
            native(
                "light",
                "xiaomi.light.ceil04",
                serde_json::from_str(CEILING).unwrap(),
            ),
            native(
                "outlet",
                "cuco.plug.v3",
                serde_json::from_str(OUTLET).unwrap(),
            ),
        ],
    );
}

#[test]
fn stored_core_function_must_belong_to_its_own_device() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    outlet_and_light(&store);
    let valid = store.devices().load_configuration().unwrap();
    let mut outlet = native_document(&store, "outlet");
    let light = native_document(&store, "light");
    let light_id = light["functions"][0]["id"].clone();
    assert_eq!(light_id, "light:2");
    let original = outlet["recognition"]["core"][0].clone();
    assert_eq!(original, "outlet:2");
    outlet["recognition"]["core"][0] = light_id;
    set_native_document(&store, "outlet", &outlet);
    assert!(store.devices().load_configuration().is_err());

    outlet["recognition"]["core"][0] = original;
    set_native_document(&store, "outlet", &outlet);
    assert_eq!(store.devices().load_configuration().unwrap(), valid);
}

#[test]
fn stored_cp7pd_needs_its_exact_type_trigger_and_channel_bindings() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    planned(
        &store,
        vec![native(
            "multi",
            "cuco.plug.cp7pd",
            serde_json::from_str(MULTI).unwrap(),
        )],
    );
    let valid = native_document(&store, "multi");
    assert!(store.devices().load_configuration().is_ok());
    assert_eq!(valid["functions"][0]["id"], "outlet:3");
    for (pointer, value) in [
        ("/model", json!("vendor.plug")),
        (
            "/instance_type",
            json!("urn:miot-spec-v2:device:outlet:0000A002:test-v1:1"),
        ),
        ("/refresh_trigger", Value::Null),
        ("/functions/0/power/piid", json!(2)),
    ] {
        let mut changed = valid.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        set_native_with_matching_metadata(&store, "multi", &changed);
        assert!(
            store.devices().load_configuration().is_err(),
            "{pointer} must fail"
        );
    }
}

#[test]
fn cp7pd_channel_validity_does_not_depend_on_diagnostic_text() {
    use crate::xiaomi::capability::RecognitionDiagnostic;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let mut instance: Value = serde_json::from_str(MULTI).unwrap();
    let master = instance["services"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|service| service["iid"] == 2)
        .unwrap();
    master["properties"][0]["access"] = json!(["read"]);
    let original = native("multi", "cuco.plug.cp7pd", instance);
    assert!(original.device().refresh_trigger().is_none());
    planned(&store, vec![original.clone()]);
    let saved = native_document(&store, "multi");

    for diagnostics in [
        vec![],
        vec![RecognitionDiagnostic {
            target: "different".into(),
            reason: "changed explanation".into(),
        }],
    ] {
        let mut encoded = saved.clone();
        encoded["recognition"]["diagnostics"] = serde_json::to_value(&diagnostics).unwrap();
        set_native_document(&store, "multi", &encoded);
        let loaded = store
            .devices()
            .load_configuration()
            .expect("diagnostics do not control stored admission");
        assert_eq!(
            loaded.devices[0]
                .native
                .as_ref()
                .unwrap()
                .device()
                .functions(),
            original.device().functions()
        );
    }
    let mut encoded = saved;
    encoded["recognition"]["diagnostics"] = json!([]);
    encoded["recognition"]["patches"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"cuco.cp7pd.refresh", "target":"outlet:3", "stage":"feedback"}));
    set_native_document(&store, "multi", &encoded);
    assert!(store.devices().load_configuration().is_err());
}

#[test]
fn missing_required_native_fields_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    outlet(&store);
    let valid = native_document(&store, "outlet");
    for field in ["functions", "recognition", "model", "instance_type"] {
        let mut changed = valid.clone();
        changed.as_object_mut().unwrap().remove(field);
        set_native_document(&store, "outlet", &changed);
        assert!(
            store.devices().load_configuration().is_err(),
            "missing {field} must fail"
        );
    }
}

#[test]
fn stored_split_records_require_valid_unique_aliases_and_channels() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    outlet(&store);
    let mut db = open_database(store.path());
    db.batch_execute("INSERT INTO split_device VALUES ('a', 'panel', 2, 'Left')")
        .unwrap();

    for sql in [
        "INSERT INTO split_device VALUES ('zero', 'panel', 0, 'Left')",
        "INSERT INTO split_device VALUES ('panel', 'panel', 2, 'Left')",
        "INSERT INTO split_device VALUES ('a', 'panel', 3, NULL)",
        "INSERT INTO split_device VALUES ('b', 'panel', 2, NULL)",
    ] {
        assert!(db.batch_execute(sql).is_err(), "{sql}");
    }
    assert!(store.devices().load_configuration().is_ok());
    assert_corruption_preserved(&store, "UPDATE split_device SET name = ' '");
}

#[test]
fn unknown_fields_are_rejected_in_native_and_function_documents() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    outlet(&store);
    let valid = native_document(&store, "outlet");
    for pointer in ["", "/functions/0"] {
        let mut changed = valid.clone();
        changed
            .pointer_mut(pointer)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("unexpected".into(), Value::Bool(true));
        set_native_document(&store, "outlet", &changed);
        assert!(
            store.devices().load_configuration().is_err(),
            "unknown field at {pointer} must fail"
        );
    }
}

#[test]
fn identity_keys_unique_ids_and_endpoints_are_enforced() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    outlet_and_light(&store);
    let mut db = open_database(store.path());
    for sql in [
        "INSERT INTO device_identity SELECT * FROM device_identity WHERE device_id = 'light'",
        "UPDATE device_identity SET endpoint = (SELECT endpoint FROM device_identity WHERE device_id = 'light')
          WHERE device_id = 'outlet'",
        "UPDATE device_identity SET unique_id = (SELECT unique_id FROM device_identity WHERE device_id = 'light')
          WHERE device_id = 'outlet'",
        "UPDATE function_reservation SET endpoint = (SELECT endpoint FROM function_reservation WHERE device_id = 'light')
          WHERE device_id = 'outlet'",
    ] {
        assert!(db.batch_execute(sql).is_err(), "{sql}");
    }
    assert!(store.devices().load_configuration().is_ok());
}

#[test]
fn duplicated_and_orphaned_group_members_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    outlet(&store);
    let mut configuration = store.devices().load_configuration().unwrap();
    configuration
        .groups
        .push(crate::configuration::GroupRelation {
            group_did: "group-1".into(),
            record_did: "record-1".into(),
            model: "vendor.group".into(),
            instance_type: None,
            is_physical: true,
            active: false,
            error: None,
            members: vec!["outlet".into()],
        });
    save(&store, &configuration);
    let mut db = open_database(store.path());
    assert!(
        db.batch_execute("INSERT INTO light_group_member VALUES ('group-1', 'outlet')")
            .is_err()
    );
    assert!(store.devices().load_configuration().is_ok());
    assert_corruption_preserved(
        &store,
        "UPDATE light_group_member SET group_did = 'missing'",
    );
}

#[test]
fn invalid_tagged_profiles_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    outlet_and_light(&store);
    let valid = native_document(&store, "light");
    for (pointer, value) in [
        ("/functions/0/lighting/profile", json!("unknown")),
        ("/functions/0/lighting/temperature", Value::Null),
        ("/functions/0/lighting/brightness/step", json!(0)),
    ] {
        let mut changed = valid.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        set_native_document(&store, "light", &changed);
        assert!(
            store.devices().load_configuration().is_err(),
            "{pointer} must fail"
        );
    }
}

#[test]
fn stored_source_keys_must_match_their_real_bindings_without_rewriting() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    outlet(&store);
    let valid = native_document(&store, "outlet");
    for id in ["main", "outlet:9"] {
        let mut changed = valid.clone();
        changed["functions"][0]["id"] = json!(id);
        changed["recognition"]["core"][0] = json!(id);
        set_native_document(&store, "outlet", &changed);
        let sql = format!("UPDATE function_reservation SET function_id = '{id}'");
        assert_corruption_preserved(&store, &sql);
        assert_eq!(native_document(&store, "outlet"), changed);
    }
}
