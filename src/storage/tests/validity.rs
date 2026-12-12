//! Native model and private JSON boundary rejection tests. Values must pass
//! the same constructors as the network boundary; corrupted records fail the
//! load without being repaired.

use super::{
    configuration::{
        assert_corruption_preserved, native_document, set_native_document,
        set_native_with_matching_metadata,
    },
    fixtures::{native, planned, save},
};
use crate::storage::Store;
use serde_json::{Value, json};

const OUTLET: &str = include_str!("../../../tests/fixtures/miot/cuco-v3-v2.json");
const MULTI: &str = include_str!("../../../tests/fixtures/miot/cuco-cp7pd-v1.json");
const CEILING: &str = include_str!("../../../tests/fixtures/miot/xiaomi-ceil04-v1.json");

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
    let mut original = store.devices().load_configuration().unwrap();
    original
        .split_devices
        .push(crate::configuration::SplitDevice {
            did: "a".into(),
            parent_did: "panel".into(),
            siid: 2,
            name: Some("Left".into()),
        });
    store.devices().save_settings(&original).unwrap();
    assert_eq!(store.devices().load_configuration().unwrap(), original);
    for expression in [
        "json_set(settings_json, '$.split_devices[0].siid', 0)",
        "json_set(settings_json, '$.split_devices[0].parent_did', 'a')",
        "json_insert(settings_json, '$.split_devices[#]', json_object('did', 'a', 'parent_did', 'panel', 'siid', 3))",
        "json_insert(settings_json, '$.split_devices[#]', json_object('did', 'b', 'parent_did', 'panel', 'siid', 2))",
        "json_set(settings_json, '$.split_devices[0].name', ' ')",
    ] {
        assert_corruption_preserved(
            &store,
            &format!("UPDATE home_configuration SET settings_json = {expression}"),
        );
        store.devices().save_settings(&original).unwrap();
    }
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
    let original = store.devices().load_configuration().unwrap();
    for field in ["key", "endpoint", "unique_id", "functions[0].endpoint"] {
        let sql = format!(
            "UPDATE home_configuration SET settings_json = json_set(settings_json,
            '$.devices[1].{field}', json_extract(settings_json, '$.devices[0].{field}'))"
        );
        assert_corruption_preserved(&store, &sql);
        store.devices().save_settings(&original).unwrap();
    }
}

#[test]
fn duplicate_members_and_missing_member_lists_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    outlet_and_light(&store);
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
            members: vec!["light".into()],
        });
    save(&store, &configuration);
    for expression in [
        "json_insert(settings_json, '$.groups[0].members[#]', 'light')",
        "json_remove(settings_json, '$.groups[0].members')",
    ] {
        assert_corruption_preserved(
            &store,
            &format!("UPDATE home_configuration SET settings_json = {expression}"),
        );
        store.devices().save_settings(&configuration).unwrap();
    }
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
        let sql = format!(
            "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.devices[0].functions[0].id', '{id}')"
        );
        assert_corruption_preserved(&store, &sql);
        assert_eq!(native_document(&store, "outlet"), changed);
    }
}
