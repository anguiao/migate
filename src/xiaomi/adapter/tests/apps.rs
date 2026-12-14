//! Shared application setups for catalog, management and CLI tests.

use super::app_source::AppSource;
use crate::{
    app::App,
    configuration::{RelayChannel, SplitDevice},
    storage::{
        Store,
        tests::{XiaomiTestFixture, fixtures, xiaomi_credentials},
    },
    xiaomi::capability::tests::source::SourceFixture,
};
use tempfile::TempDir;

pub(crate) fn fixture(did: &str, model: &str, data: &str) -> SourceFixture {
    SourceFixture::new(did, model, serde_json::from_str(data).unwrap())
}

pub(crate) fn light(did: &str) -> SourceFixture {
    fixture(
        did,
        "xiaomi.light.ceil04",
        include_str!("../../../../tests/fixtures/miot/xiaomi-ceil04-v1.json"),
    )
}

pub(crate) fn air_conditioner() -> SourceFixture {
    fixture(
        "ac",
        "lumi.acpartner.mcn04",
        include_str!("../../../../tests/fixtures/miot/lumi-mcn04-v1.json"),
    )
}

pub(crate) fn thermometer() -> SourceFixture {
    fixture(
        "sensor",
        "miaomiaoce.sensor_ht.t6",
        include_str!("../../../../tests/fixtures/miot/miaomiaoce-t6-v1.json"),
    )
}

pub(crate) fn panel() -> SourceFixture {
    fixture(
        "panel",
        "zimi.switch.dhkg02",
        include_str!("../../../../tests/fixtures/miot/zimi-dhkg02-v2.json"),
    )
}

pub(crate) fn open_confirmed(store: Store) -> (AppSource, App) {
    let source = AppSource::new(&store, None);
    source.confirm_all();
    let app = App::open(source.handle.clone(), store);
    (source, app)
}

pub(crate) fn confirmed(devices: Vec<SourceFixture>) -> (TempDir, AppSource, App) {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    fixtures::planned(&store, devices);
    let (source, app) = open_confirmed(store);
    (directory, source, app)
}

pub(crate) fn light_group() -> (TempDir, AppSource, App) {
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
    let mut configuration = fixtures::planned(&store, vec![light("member"), light("other"), group]);
    configuration.groups.push(relation);
    store
        .xiaomi()
        .fixture_replace(&xiaomi_credentials("account"))
        .unwrap();
    fixtures::save(&store, &configuration);
    let (source, app) = open_confirmed(store);
    (directory, source, app)
}

pub(crate) fn split_panel(
    configure: impl FnOnce(&mut [RelayChannel]),
) -> (TempDir, AppSource, App) {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let mut config = fixtures::planned(&store, vec![panel()]);
    config.split_devices.push(SplitDevice {
        did: "left".into(),
        parent_did: "panel".into(),
        name: Some("左键".into()),
        siid: 2,
    });
    configure(&mut config.relay_channels);
    store
        .xiaomi()
        .fixture_replace(&xiaomi_credentials("account"))
        .unwrap();
    fixtures::save(&store, &config);
    let (source, app) = open_confirmed(store);
    (directory, source, app)
}
