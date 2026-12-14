use super::*;
use crate::storage::tests::{XiaomiTestFixture, xiaomi_credentials};
use crate::{
    storage::{Store, tests::fixtures},
    xiaomi::{adapter::tests::app_source::AppSource, capability::tests::source::SourceFixture},
};
#[test]
fn relay_is_selectable_by_capability_before_mode_feedback() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let fixture = SourceFixture::new(
        "panel",
        "zimi.switch.dhkg01",
        serde_json::from_str(include_str!(
            "../../../../tests/fixtures/miot/zimi-dhkg01-v2.json"
        ))
        .unwrap(),
    );
    fixtures::planned(&store, vec![fixture]);
    let source = AppSource::new(&store, None);
    source.confirm_all();
    let app = crate::app::App::open(source.handle, store);
    let catalog = Catalog::new(&app);
    assert_eq!(
        catalog.list(Some("pan"), Some("relay"), false).counts.total,
        1
    );
    assert_eq!(
        catalog
            .select("panel", None, Operation::Power)
            .unwrap()
            .key
            .id,
        "relay:2"
    );
}

fn fixture(did: &str, model: &str, data: &str) -> SourceFixture {
    SourceFixture::new(did, model, serde_json::from_str(data).unwrap())
}

#[test]
fn binding_and_completion_share_access_and_temperature_constraints() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    fixtures::planned(
        &store,
        vec![
            fixture(
                "ac",
                "lumi.acpartner.mcn04",
                include_str!("../../../../tests/fixtures/miot/lumi-mcn04-v1.json"),
            ),
            fixture(
                "sensor",
                "miaomiaoce.sensor_ht.t6",
                include_str!("../../../../tests/fixtures/miot/miaomiaoce-t6-v1.json"),
            ),
        ],
    );
    let source = AppSource::new(&store, None);
    source.confirm_all();
    let app = App::open(source.handle.clone(), store);
    app.rename(&fixtures::device_key("sensor"), "Room 温湿度")
        .unwrap();
    let catalog = Catalog::new(&app);
    let target = catalog.select("ac", None, Operation::SensorTarget).unwrap();
    assert_eq!(target.key.id, "air-conditioner:3");
    let candidates = catalog
        .function_candidates("Room 温湿度", Operation::SensorSource)
        .unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].id, "temperature:3:1001");
    let result = catalog
        .select("sensor", None, Operation::SensorSource)
        .unwrap();
    assert_eq!(result.key.id, candidates[0].id);
    assert_eq!(result.function.function_key(), &result.key);
    assert!(matches!(
        catalog.select("sensor", Some("humidity:3:1008"), Operation::SensorSource),
        Err(SelectionError::Unsupported { .. })
    ));
    let filtered = catalog.list(Some("温湿"), Some("humidity"), false);
    assert_eq!(filtered.counts.total, 1);
    assert!(
        filtered.devices[0]
            .functions
            .iter()
            .any(|f| f.kind == "temperature")
    );
    source.forbid("sensor");
    let restricted = Catalog::new(&app);
    assert!(
        restricted
            .device_candidates(Some(Operation::SensorSource))
            .is_empty()
    );
    assert!(matches!(
        restricted.select("sensor", None, Operation::SensorSource),
        Err(SelectionError::AccessDenied { .. })
    ));
    source.remove("sensor").unwrap();
    assert!(Catalog::new(&app).lookup("Room 温湿度").is_err());
}

#[test]
fn pending_records_preserve_runtime_and_count_each_did_once() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    fixtures::planned(
        &store,
        vec![fixture(
            "member",
            "xiaomi.light.ceil04",
            include_str!("../../../../tests/fixtures/miot/xiaomi-ceil04-v1.json"),
        )],
    );
    let source = AppSource::new(&store, None);
    source.confirm_all();
    let app = App::open(source.handle.clone(), store);
    source
        .physical
        .as_ref()
        .unwrap()
        .set_availability(crate::device::Availability::Available);
    for did in ["member", "new"] {
        source.handle.pending(
            &fixtures::device_key(did),
            &app.current().configuration,
            "planning failed".into(),
        );
    }
    let catalog = Catalog::new(&app);
    let list = catalog.list(None, None, true);
    let mut diagnostic = catalog.diagnostics.devices[0].clone();
    diagnostic.functions[0].read_problem = Some("read failed".into());
    diagnostic.battery_problem = Some("battery read failed".into());
    let mut device = list.devices[0].clone();
    device.collect_issues(&diagnostic);
    assert!(device.issues.contains(&Issue::Read("read failed".into())));
    assert!(
        device
            .issues
            .contains(&Issue::Battery("battery read failed".into()))
    );
    assert_eq!(list.counts.total, 2);
    assert_eq!(list.counts.issues, 2);
    assert_eq!(list.counts.available, 1);
    assert_eq!(list.counts.pending, 1);
    assert_eq!(list.devices[0].functions.len(), 1);
}

#[test]
fn group_records_are_query_only_and_hidden_members_remain_operable() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let group = fixture(
        "group",
        "mijia.light.group3",
        include_str!("../../../../tests/fixtures/miot/mijia-group3-v3.json"),
    );
    let mut relation = fixtures::relation("group", &["member", "other"], true, true);
    relation.model = group.model().into();
    relation.instance_type = Some(group.instance_type().into());
    let light = |id| {
        fixture(
            id,
            "xiaomi.light.ceil04",
            include_str!("../../../../tests/fixtures/miot/xiaomi-ceil04-v1.json"),
        )
    };
    let mut configuration = fixtures::planned(&store, vec![light("member"), light("other"), group]);
    configuration.groups.push(relation);
    store
        .xiaomi()
        .fixture_replace(&xiaomi_credentials("account"))
        .unwrap();
    fixtures::save(&store, &configuration);
    let source = AppSource::new(&store, None);
    source.confirm_all();
    let app = App::open(source.handle.clone(), store);
    let catalog = Catalog::new(&app);
    assert_eq!(catalog.list(None, None, false).counts.total, 3);
    assert_eq!(catalog.lookup("record-group").unwrap().0.did, "group");
    assert!(matches!(
        catalog.select("record-group", None, Operation::Power),
        Err(SelectionError::Alias(_))
    ));
    let member = catalog.lookup("member").unwrap().0;
    assert!(!member.published);
    assert!(catalog.select("member", None, Operation::Power).is_ok());
    assert!(matches!(
        catalog.lookup(&member.name),
        Err(SelectionError::AmbiguousDevice(_))
    ));
    assert!(
        catalog
            .device_candidates(None)
            .iter()
            .filter(|c| c.name == member.name)
            .all(|c| c.insert == c.id)
    );
}

#[test]
fn split_record_and_duplicate_functions_require_real_identifiers() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let mut config = fixtures::planned(
        &store,
        vec![fixture(
            "panel",
            "zimi.switch.dhkg02",
            include_str!("../../../../tests/fixtures/miot/zimi-dhkg02-v2.json"),
        )],
    );
    config
        .split_devices
        .push(crate::configuration::SplitDevice {
            did: "left".into(),
            parent_did: "panel".into(),
            name: Some("左键".into()),
            siid: 2,
        });
    for channel in &mut config.relay_channels {
        channel.label = "回路".into();
    }
    store
        .xiaomi()
        .fixture_replace(&xiaomi_credentials("account"))
        .unwrap();
    fixtures::save(&store, &config);
    let source = AppSource::new(&store, None);
    source.confirm_all();
    let app = App::open(source.handle.clone(), store);
    let catalog = Catalog::new(&app);
    assert_eq!(catalog.list(None, None, false).counts.total, 1);
    assert_eq!(
        catalog
            .lookup("left")
            .unwrap()
            .1
            .unwrap()
            .function
            .as_deref(),
        Some("relay:2")
    );
    assert!(matches!(
        catalog.select("left", None, Operation::Relay),
        Err(SelectionError::Alias(_))
    ));
    for function in [None, Some("回路")] {
        assert!(
            matches!(catalog.select("panel",function,Operation::Relay),Err(SelectionError::AmbiguousFunction(choices)) if choices.len()==2 && choices.iter().all(|c| c.insert==c.id))
        );
    }
    assert_eq!(
        catalog
            .select("panel", Some("relay:2"), Operation::Relay)
            .unwrap()
            .key
            .id,
        "relay:2"
    );
}

#[test]
fn unpublished_group_retains_its_saved_name_only_in_its_own_home() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let group = fixture(
        "group",
        "mijia.light.group3",
        include_str!("../../../../tests/fixtures/miot/mijia-group3-v3.json"),
    );
    let mut relation = fixtures::relation("group", &[], true, false);
    relation.model = group.model().into();
    relation.instance_type = Some(group.instance_type().into());
    let mut config = fixtures::planned(&store, vec![group]);
    config.groups.push(relation);
    config.devices[0].label = "客厅组".into();
    config.devices[0].native = None;
    config.descriptions.clear();
    fixtures::save(&store, &config);
    store
        .xiaomi()
        .fixture_replace(&xiaomi_credentials("account"))
        .unwrap();
    let source = AppSource::new(&store, None);
    let app = App::open(source.handle.clone(), store);
    let catalog = Catalog::new(&app);
    assert_eq!(catalog.list(None, None, true).counts.not_published, 1);
    assert_eq!(catalog.lookup("客厅组").unwrap().0.did, "group");
    assert!(catalog.device_candidates(Some(Operation::Power)).is_empty());
    source.handle.pending(
        &fixtures::device_key("group"),
        &app.current().configuration,
        "refresh failed".into(),
    );
    assert_eq!(
        Catalog::new(&app).lookup("客厅组").unwrap().0.status,
        Status::Pending
    );
    source.scope(crate::configuration::Scope {
        home_id: "other".into(),
        ..fixtures::scope()
    });
    let other = Catalog::new(&app);
    assert!(other.device_candidates(None).is_empty());
    assert!(other.lookup("record-group").is_err());
}

#[test]
fn exact_device_id_wins_against_another_saved_name() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let light = |did| {
        fixture(
            did,
            "xiaomi.light.ceil04",
            include_str!("../../../../tests/fixtures/miot/xiaomi-ceil04-v1.json"),
        )
    };
    fixtures::planned(&store, vec![light("001"), light("002")]);
    let source = AppSource::new(&store, None);
    let app = App::open(source.handle.clone(), store);
    app.rename(&fixtures::device_key("002"), "001").unwrap();
    let catalog = Catalog::new(&app);
    assert_eq!(catalog.lookup("001").unwrap().0.did, "001");
    assert!(catalog.lookup("00").is_err());
    assert_eq!(
        catalog.list(Some("00"), Some("light"), false).counts.total,
        2
    );
    assert_eq!(
        catalog.list(Some("00"), Some("relay"), false).counts.total,
        0
    );
    let candidates = catalog.device_candidates(None);
    assert_eq!(
        candidates
            .iter()
            .find(|item| item.id == "002")
            .unwrap()
            .insert,
        "002"
    );
    let data = serde_json::to_string(&catalog.list(None, None, false)).unwrap();
    assert_eq!(
        serde_json::from_str::<DeviceList>(&data).unwrap(),
        catalog.list(None, None, false)
    );
}
