//! Catalog upgrades and current-model restart restoration.
use super::*;

#[test]
fn recognizing_occupancy_on_startup_preserves_light_level_identity_and_restores_unknown_state() {
    let instance = serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/miot/linp-hb01-v3.json"
    ))
    .unwrap();
    let rig = Rig::custom_lights(&[("one", "linp.sensor_occupy.hb01", instance)]);
    let key = DeviceKey::new("xiaomi", "one");
    let current = rig.store.devices().load_configuration().unwrap();
    let full = SourceFixture::committed(&current, "one");
    let mut before = crate::configuration::tests::support::next(
        &crate::configuration::CommittedConfiguration::empty(),
        current.scope.unwrap(),
        vec![full.previously_recognized(&["illuminance:2:5"], false)],
    )
    .configuration;
    before.devices[0].label = "Saved state device".into();
    let before = crate::storage::tests::fixtures::save(&rig.store, &before);
    let (source, _) = rig.reopen_adapter();
    let app = crate::app::App::open(source.source_handle(), rig.store.clone());
    let plan = app.plan().unwrap().unwrap();
    app.apply(app.prepare(plan)).unwrap();
    let current = app.current().configuration.clone();
    let old = before.device(&key).unwrap();
    let saved = current.device(&key).unwrap();
    assert_eq!(saved.unique_id, old.unique_id);
    assert_eq!(saved.endpoint, old.endpoint);
    assert_eq!(saved.label, old.label);
    assert_eq!(saved.configuration_version, old.configuration_version + 1);
    assert_eq!(current.root_version, before.root_version + 1);
    assert_eq!(current.descriptions, before.descriptions);
    assert_eq!(saved.functions[0], old.functions[0]);
    assert_eq!(saved.functions[1].id, "occupancy:2:1");
    assert_ne!(saved.functions[1].endpoint, saved.functions[0].endpoint);
    let (restored, _) = rig.reopen_adapter();
    let app = crate::app::App::open(restored.source_handle(), rig.store.clone());
    assert_eq!(app.current().configuration, current);
    assert_eq!(
        function(&restored.context, "one", "occupancy:2:1")
            .snapshot()
            .state_sensor()
            .unwrap()
            .active,
        None
    );
    assert_eq!(
        restored.context.diagnostics().devices[0]
            .functions
            .iter()
            .find(|f| f.function == "occupancy:2:1")
            .unwrap()
            .observation_source,
        None
    );
}
