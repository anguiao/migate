//! Configuration persistence through household settings and per-device descriptions.

use super::{
    database::{native_json, open_database, overwrite_native_json},
    fixtures,
};
pub(super) use crate::configuration::tests::support::{fixture, native, next, scope};
use crate::xiaomi::capability::tests::source::SourceFixture;
use crate::{
    configuration::{self, CommittedConfiguration},
    device::{DeviceKey, FunctionKind, LightProfile},
    matter,
    storage::Store,
};
use diesel::{connection::SimpleConnection, prelude::*, sql_query, sql_types::Text};
use serde_json::{Value, json};

mod lighting;
mod split_devices;

const OUTLET: &str = include_str!("../../../../tests/fixtures/miot/cuco-v3-v2.json");
const MULTI: &str = include_str!("../../../../tests/fixtures/miot/cuco-cp7pd-v1.json");
const CEILING: &str = include_str!("../../../../tests/fixtures/miot/xiaomi-ceil04-v1.json");
const LS2307: &str = include_str!("../../../../tests/fixtures/miot/devcea-ls2307-v1.json");

#[test]
fn persists_the_complete_original_miot_description() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let instance: Value = serde_json::from_str(LS2307).unwrap();
    let mut source = instance.clone();
    source["unrecognized-vendor-extension"] = json!({"preserve": [1, "untouched"]});
    let expected = source.clone();
    let configuration = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![native("did", "devcea.light.ls2307", source.clone())],
    )
    .configuration;
    save(&store, &configuration);
    assert_eq!(load(&store).descriptions[0].instance, expected);
    let settings: String = crate::storage::schema::home_configuration::table
        .select(crate::storage::schema::home_configuration::settings_json)
        .first(&mut *store.connection())
        .unwrap();
    let settings: Value = serde_json::from_str(&settings).unwrap();
    assert!(settings.get("descriptions").is_none());
    assert!(settings["devices"][0].get("native").is_none());
    assert!(
        !settings
            .to_string()
            .contains("unrecognized-vendor-extension")
    );
    assert_eq!(
        load(&store).descriptions[0].name.as_deref(),
        Some("devcea.light.ls2307")
    );
    assert_eq!(load(&store).devices.len(), 1);
}

#[test]
fn rejects_invalid_or_mismatched_raw_source_without_modifying_storage() {
    for sql in [
        "UPDATE device_admission SET instance_json = '{'",
        "UPDATE device_admission SET instance_json = json_set(instance_json, '$.type',
            'urn:miot-spec-v2:device:outlet:0000A002:other:1')",
        "UPDATE device_admission SET model = 'other.model'",
        "UPDATE device_admission SET diagnostic = 'unexpected diagnostic'",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        seed(&store, vec![fixture("did", "cuco.plug.v3", OUTLET)]);
        assert_corruption_preserved(&store, sql);
    }
}

pub(super) fn save(store: &Store, config: &CommittedConfiguration) {
    fixtures::save(store, config);
}

pub(super) fn load(store: &Store) -> CommittedConfiguration {
    store.devices().load_configuration().unwrap()
}

pub(super) fn native_document(store: &Store, did: &str) -> Value {
    native_json(&mut store.connection(), did)
}

pub(super) fn set_native_document(store: &Store, did: &str, document: &Value) {
    overwrite_native_json(&mut store.connection(), did, document);
}

pub(super) fn set_native_with_matching_metadata(store: &Store, did: &str, document: &Value) {
    let mut db = store.connection();
    let model = document["model"].as_str().unwrap();
    let instance_type = document["instance_type"].as_str().unwrap();
    sql_query(
        "UPDATE device_admission SET model = ?, instance_type = ?,
         instance_json = json_set(instance_json, '$.type', ?)
         WHERE source = 'xiaomi' AND device_id = ?",
    )
    .bind::<Text, _>(model)
    .bind::<Text, _>(instance_type)
    .bind::<Text, _>(instance_type)
    .bind::<Text, _>(did)
    .execute(&mut *db)
    .unwrap();
    overwrite_native_json(&mut db, did, document);
}

pub(super) fn assert_corruption_preserved(store: &Store, sql: &str) {
    let mut db = open_database(store.path());
    db.batch_execute("PRAGMA ignore_check_constraints = ON; PRAGMA foreign_keys = OFF;")
        .unwrap();
    db.batch_execute(sql).unwrap();
    drop(db);
    let before = std::fs::read(store.path()).unwrap();
    let error = store.devices().load_configuration().unwrap_err();
    assert_eq!(error.operation(), "load bridge configuration");
    assert_eq!(error.path(), store.path());
    assert!(std::fs::read(store.path()).unwrap() == before, "{sql}");
}

pub(super) fn seed(store: &Store, devices: Vec<SourceFixture>) -> CommittedConfiguration {
    let config = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        devices,
    )
    .configuration;
    save(store, &config);
    config
}

#[test]
fn a_device_present_in_two_scopes_gets_a_new_identity_and_endpoints() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let outlet = fixture("did", "cuco.plug.v3", OUTLET);
    let mut config = seed(&store, vec![outlet.clone()]);
    config.devices[0].label = "Home name".into();
    save(&store, &config);
    let original_identity = config.devices[0].unique_id.clone();
    for target in [
        scope("account-two", "home"),
        scope("account-two", "different-home"),
        scope("account", "home"),
    ] {
        let last_max = config.max_endpoint;
        config = next(&config, target.clone(), vec![outlet.clone()]).configuration;
        save(&store, &config);
        let restored = load(&store);
        assert_eq!(restored.scope, Some(target));
        assert_eq!(restored.devices.len(), 1);
        assert_ne!(restored.devices[0].unique_id, original_identity);
        assert_eq!(restored.devices[0].label, "cuco.plug.v3");
        assert!(restored.devices[0].endpoint > last_max);
        assert!(restored.devices[0].functions[0].endpoint > last_max);
    }
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(load(&store), config);
    let native = native_document(&store, "did");
    for dynamic in [
        "online",
        "authenticated",
        "pending",
        "current_power",
        "group_id",
        "uid",
        "home_id",
    ] {
        assert!(native.get(dynamic).is_none(), "{dynamic}");
    }
}

#[test]
fn late_withdrawal_failure_rolls_back_and_sanitizes_database_errors() {
    use std::error::Error as _;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let original = seed(&store, vec![fixture("did", "cuco.plug.v3", OUTLET)]);
    let key = &original.devices[0].key;
    let mut db = open_database(store.path());
    db.batch_execute("CREATE TRIGGER reject_withdrawal AFTER DELETE ON device_admission BEGIN SELECT RAISE(ABORT, 'private details'); END;").unwrap();
    let mut changed = original.clone();
    changed.devices.clear();
    changed.descriptions.clear();
    changed.root_version += 1;
    let error = store
        .devices()
        .withdraw_sources(&original, &changed, [key])
        .unwrap_err();
    let source = error.source().unwrap();
    assert_eq!(source.to_string(), "SQLite statement failed");
    assert!(source.source().is_none());
    assert!(!format!("{error:?} {error}").contains("private details"));
    assert_eq!(load(&store), original);
    db.batch_execute("DROP TRIGGER reject_withdrawal;").unwrap();
    store
        .devices()
        .withdraw_sources(&original, &changed, [key])
        .unwrap();
    assert_eq!(load(&store), changed);
}

#[test]
fn stored_identity_names_and_endpoints_survive_withdrawal_and_republication() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let multi = fixture("multi", "cuco.plug.cp7pd", MULTI);
    let mut original = seed(&store, vec![multi.clone()]);
    original.devices[0].label = "Home name".into();
    save(&store, &original);
    let other = fixture("other", "cuco.plug.cp7pd", MULTI);
    let withdrawn = next(&original, scope("account", "home"), vec![other.clone()]).configuration;
    save(&store, &withdrawn);
    assert!(withdrawn.devices[0].native.is_none());
    assert!(!withdrawn.derive().published.contains(multi.device().key()));
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(load(&store), withdrawn);
    let restored = next(&withdrawn, scope("account", "home"), vec![multi, other]).configuration;
    save(&store, &restored);
    assert_eq!(load(&store), restored);
    let saved = &restored.devices[0];
    assert_eq!(saved.unique_id, original.devices[0].unique_id);
    assert_eq!(saved.endpoint, 2);
    assert_eq!(
        saved
            .functions
            .iter()
            .map(|function| function.endpoint)
            .collect::<Vec<_>>(),
        [3, 4, 5]
    );
    assert_eq!(saved.label, "Home name");
    assert_eq!(
        saved.configuration_version,
        original.devices[0].configuration_version + 2
    );
    assert_eq!(restored.devices[1].endpoint, 6);
}

#[test]
fn invalid_stored_publications_preserve_the_original_bytes_and_bridge_identity() {
    for sql in [
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.devices[0].functions[2].id', '')",
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.devices[0].functions[2].endpoint', 65535)",
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.devices[0].endpoint', 3)",
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.devices[0].unique_id', 'broken')",
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.devices[0].configuration_version', 0)",
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.devices[0].functions[0].endpoint', 2)",
        "UPDATE home_configuration SET root_version = 0",
        "UPDATE home_configuration SET max_endpoint = 3",
        "UPDATE home_configuration SET uid = NULL, home_id = NULL",
        "UPDATE home_configuration SET uid = NULL",
        "UPDATE home_configuration SET waiting_for_home = 2",
        "DELETE FROM home_configuration",
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.descriptions', json('[]'))",
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.devices[0].native', json('{}'))",
        "UPDATE device_admission SET native_json = json_set(native_json, '$.functions[2].kind', 'unknown')",
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.devices[0].label', '123456789012345678901234567890123')",
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.devices[0].functions', json('[]'))",
        "UPDATE home_configuration SET settings_json = json_remove(settings_json, '$.devices[0].functions[2]')",
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.devices', json('[]'))",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        seed(&store, vec![fixture("multi", "cuco.plug.cp7pd", MULTI)]);
        let bridge = store.load_identity().unwrap();
        assert_corruption_preserved(&store, sql);
        assert_eq!(store.load_identity().unwrap(), bridge);
    }
}

#[test]
fn failed_configuration_write_does_not_allocate_endpoints() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let before = load(&store);
    let multi = fixture("multi", "cuco.plug.cp7pd", MULTI);
    let plan = next(&before, scope("account", "home"), vec![multi.clone()]);
    let planned = &plan.configuration;
    store.connection().batch_execute("CREATE TRIGGER reject_configuration AFTER UPDATE ON home_configuration BEGIN SELECT RAISE(ABORT, 'secret'); END;").unwrap();
    assert!(
        store
            .devices()
            .commit_topology(&before, planned, &plan.confirmed_admissions, None)
            .is_err()
    );
    assert_eq!(load(&store), before);
    store
        .connection()
        .batch_execute("DROP TRIGGER reject_configuration;")
        .unwrap();
    let retry = next(&load(&store), scope("account", "home"), vec![multi]).configuration;
    assert_eq!(retry.devices[0].endpoint, 2);
    assert_eq!(retry.devices[0].functions, planned.devices[0].functions);
    save(&store, &retry);
    assert_eq!(load(&store), retry);
}

#[test]
fn cache_and_selected_scope_are_account_and_home_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let multi = fixture("multi", "cuco.plug.cp7pd", MULTI);
    let first = seed(&store, vec![multi]);
    let second = next(
        &first,
        scope("account", "home-two"),
        vec![fixture("other", "cuco.plug.v3", OUTLET)],
    )
    .configuration;
    save(&store, &second);
    let third = next(
        &second,
        scope("other-account", "home-three"),
        vec![fixture("third", "cuco.plug.v3", OUTLET)],
    )
    .configuration;
    save(&store, &third);
    drop(store);
    let restored = load(&Store::open(dir.path()).unwrap());
    assert_eq!(restored.scope, Some(scope("other-account", "home-three")));
    assert_eq!(
        restored
            .devices
            .iter()
            .filter(|device| device.native.is_some())
            .map(|device| device.key.id.as_str())
            .collect::<Vec<_>>(),
        ["third"]
    );
    assert!(restored.device(&first.devices[0].key).is_none());
    assert!(restored.device(&second.devices[0].key).is_none());
    assert!(restored.devices[0].endpoint > second.max_endpoint);
}

#[test]
fn an_empty_replacement_home_preserves_the_allocated_endpoint_limit() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let outlet = fixture("did", "cuco.plug.v3", OUTLET);
    let original = seed(&store, vec![outlet.clone()]);

    let home = scope("other-account", "new-home");
    let empty = next(&original, home.clone(), Vec::new()).configuration;
    assert_eq!(empty.max_endpoint, original.max_endpoint);
    save(&store, &empty);
    drop(store);
    let reopened = Store::open(dir.path()).unwrap();
    let restored = load(&reopened);
    assert_eq!(restored, empty);
    assert!(restored.devices.is_empty());
    let next = next(&restored, home, vec![outlet]).configuration;
    assert!(next.devices[0].endpoint > original.max_endpoint);
    assert!(next.devices[0].functions[0].endpoint > original.max_endpoint);
    save(&reopened, &next);
    assert_eq!(load(&reopened), next);
}

#[test]
fn admission_requires_confirmation_and_an_update_cannot_recreate_a_missing_row() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let before = load(&store);
    let outlet = fixture("did", "cuco.plug.v3", OUTLET);
    let plan = next(&before, scope("account", "home"), vec![outlet]);
    assert!(
        store
            .devices()
            .commit_topology(&before, &plan.configuration, &Default::default(), None)
            .is_err()
    );
    assert_eq!(load(&store), before);
    store
        .devices()
        .commit_topology(
            &before,
            &plan.configuration,
            &plan.confirmed_admissions,
            None,
        )
        .unwrap();

    let current = plan.configuration;
    open_database(store.path())
        .batch_execute("DELETE FROM device_admission WHERE device_id = 'did'")
        .unwrap();
    let mut candidate = current.clone();
    candidate.descriptions[0].name = Some("New description".into());
    let error = store
        .devices()
        .commit_topology(&current, &candidate, &plan.confirmed_admissions, None)
        .unwrap_err();
    assert!(error.to_string().contains("SQLite record is missing"));
    assert!(load(&store).descriptions.is_empty());
}

#[test]
fn unpublished_admission_changes_preserve_other_descriptions_and_publication() {
    use crate::xiaomi::capability::SourceDiagnostic;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let previous = seed(&store, vec![fixture("outlet", "cuco.plug.v3", OUTLET)]);
    let mut unsupported = fixture("unsupported", "vendor.not_recognized", OUTLET).raw;
    unsupported.diagnostic = Some(SourceDiagnostic::Problem(
        "No supported capabilities".into(),
    ));
    let mut candidate = previous.clone();
    candidate.descriptions.push(unsupported.clone());
    let confirmations = [unsupported.key].into_iter().collect();
    let mut db = open_database(store.path());
    db.batch_execute(
        "CREATE TRIGGER reject_existing_description BEFORE UPDATE ON device_admission
           WHEN NEW.device_id = 'outlet' BEGIN SELECT RAISE(ABORT, 'unrelated description'); END;",
    )
    .unwrap();
    store
        .devices()
        .commit_topology(&previous, &candidate, &confirmations, None)
        .unwrap();
    assert_eq!(load(&store), candidate);
    let mut changed = candidate.clone();
    changed.descriptions[1].diagnostic = Some(SourceDiagnostic::Problem(
        "A different recognition issue".into(),
    ));
    store
        .devices()
        .commit_topology(&candidate, &changed, &Default::default(), None)
        .unwrap();
    assert_eq!(load(&store), changed);
    assert_eq!(previous.derive().published, changed.derive().published);
}

#[test]
fn confirmed_relations_and_historical_reservations_commit_as_one_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let original = seed(
        &store,
        vec![
            fixture("first", "xiaomi.light.ceil04", CEILING),
            fixture("second", "xiaomi.light.ceil04", CEILING),
        ],
    );
    let mut planned = next(
        &original,
        scope("account", "home"),
        vec![fixture("first", "xiaomi.light.ceil04", CEILING)],
    )
    .configuration;
    planned.devices[0].label = "First renamed".into();
    planned.groups = vec![
        configuration::GroupRelation {
            group_did: "group-one".into(),
            record_did: "record-one".into(),
            model: "xiaomi.group".into(),
            instance_type: Some("urn:miot-spec-v2:device:light:0000A001:vendor:1".into()),
            is_physical: false,
            active: true,
            error: None,
            members: vec!["first".into(), "second".into()],
        },
        configuration::GroupRelation {
            group_did: "group-two".into(),
            record_did: "record-two".into(),
            model: "xiaomi.group".into(),
            instance_type: None,
            is_physical: true,
            active: false,
            error: Some("native group description has no instance type".into()),
            members: Vec::new(),
        },
    ];
    save(&store, &planned);
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(load(&store), planned);
    let retained = &planned.devices[1];
    assert!(retained.native.is_none());
    assert_eq!(retained.unique_id, original.devices[1].unique_id);
    assert_eq!(retained.functions, original.devices[1].functions);

    let mut changed = planned.clone();
    changed.groups.clear();
    changed.devices[0].label = "Must not persist".into();
    store.connection().batch_execute("CREATE TRIGGER reject_clear AFTER UPDATE OF settings_json ON home_configuration BEGIN SELECT RAISE(ABORT, 'injected failure'); END;").unwrap();
    assert!(
        store
            .devices()
            .commit_topology(&planned, &changed, &Default::default(), None)
            .is_err()
    );
    assert_eq!(
        load(&store),
        planned,
        "native facts, names, versions, reservations and both active/inactive relations roll back together"
    );
}

#[test]
fn failed_topology_commit_rolls_back_the_subscription_reset_and_all_rows() {
    use rs_matter::persist::{BASIC_INFO_KEY, PERSISTENT_SUBSCRIPTIONS_START};

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let household = |light| {
        let mut devices = vec![light];
        devices.extend(
            ["second", "third", "fourth", "other"]
                .map(|did| fixture(did, "xiaomi.light.ceil04", CEILING)),
        );
        devices
    };
    let mut before = seed(
        &store,
        household(fixture("light", "xiaomi.light.ceil04", CEILING)),
    );
    before.groups = vec![
        fixtures::relation("group-one", &["light", "second"], false, true),
        fixtures::relation("group-two", &["third", "fourth"], false, true),
    ];
    save(&store, &before);

    let mut instance: Value = serde_json::from_str(CEILING).unwrap();
    let urn = "urn:miot-spec-v2:device:light:0000A001:xiaomi-ceil04:2:0000C802";
    instance["type"] = json!(urn);
    let mut after = next(
        &before,
        scope("account", "home"),
        household(native("light", "xiaomi.light.ceil04", instance)),
    )
    .configuration;
    after.groups = before.groups.clone();
    after.groups[0].members.push("other".into());
    after.groups[1].error = Some("updated group diagnostic".into());
    assert_ne!(after.descriptions, before.descriptions);
    let key = DeviceKey::new("xiaomi", "light");
    assert_ne!(
        after.device(&key).unwrap().native,
        before.device(&key).unwrap().native
    );
    assert_ne!(after.groups, before.groups);

    let subscription = [4, 5, 6];
    let unrelated = [1, 2, 3];
    store
        .matter()
        .put(PERSISTENT_SUBSCRIPTIONS_START, &subscription)
        .unwrap();
    store.matter().put(BASIC_INFO_KEY, &unrelated).unwrap();
    store
        .connection()
        .batch_execute(
            "CREATE TRIGGER reject_group AFTER UPDATE OF settings_json ON home_configuration
               BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )
        .unwrap();
    let saved_db = std::fs::read(store.path()).unwrap();

    assert!(
        store
            .devices()
            .commit_topology(
                &before,
                &after,
                &Default::default(),
                Some(matter::subscription_keys()),
            )
            .is_err()
    );
    assert_eq!(load(&store), before);
    assert!(std::fs::read(store.path()).unwrap() == saved_db);
    assert_eq!(
        store.matter().get(PERSISTENT_SUBSCRIPTIONS_START).unwrap(),
        Some(subscription.to_vec())
    );
    assert_eq!(
        store.matter().get(BASIC_INFO_KEY).unwrap(),
        Some(unrelated.to_vec())
    );

    store
        .connection()
        .batch_execute("DROP TRIGGER reject_group;")
        .unwrap();
    store
        .devices()
        .commit_topology(
            &before,
            &after,
            &Default::default(),
            Some(matter::subscription_keys()),
        )
        .unwrap();
    drop(store);
    let restored = Store::open(dir.path()).unwrap();
    assert_eq!(load(&restored), after);
    assert_eq!(
        restored
            .matter()
            .get(PERSISTENT_SUBSCRIPTIONS_START)
            .unwrap(),
        None
    );
    assert_eq!(
        restored.matter().get(BASIC_INFO_KEY).unwrap(),
        Some(unrelated.to_vec())
    );
}

#[test]
fn storage_rejects_invalid_relay_identity_and_missing_function_reservation() {
    for sql in [
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.relay_channels[0].mode', 'unsupported')",
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.relay_channels[0].device_type', 'unsupported')",
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.relay_channels[0].unique_id', 'invalid')",
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.relay_channels[0].label', '123456789012345678901234567890123')",
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.relay_channels[0].key.id', 'relay:99')",
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.relay_channels[0].configuration_version', 4294967296)",
        "UPDATE home_configuration SET settings_json = json_set(settings_json, '$.relay_channels[0].unique_id', json_extract(settings_json, '$.devices[0].unique_id'))",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        seed(
            &store,
            vec![fixture(
                "panel",
                "zimi.switch.dhkg05",
                include_str!("../../../../tests/fixtures/miot/zimi-dhkg05-v1.json"),
            )],
        );
        assert_corruption_preserved(&store, sql);
    }
}
