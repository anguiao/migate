use super::{outlet, status, support::assert_one_settings_write};
use crate::storage::tests::database::open_database;
use crate::{
    app::App, storage::Store, terminal::bridge::Context,
    xiaomi::adapter::tests::app_source::AppSource,
};
use diesel::connection::SimpleConnection;
use futures_lite::future::{block_on, poll_once};
use std::rc::Rc;

#[test]
fn empty_saved_name_survives_restart_and_later_directory_names() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let source = AppSource::new(&store, Some(outlet()));
    let key = outlet().key().clone();
    let app = Rc::new(App::open(source.handle.clone(), store.clone()));
    let before = app.current().configuration.device(&key).unwrap().clone();
    let physical = source.physical.as_ref().unwrap();
    let status = status(&store);
    let terminal = Context::committed(app.clone(), &status);
    assert!(
        block_on(terminal.handle_line("list"))
            .unwrap()
            .unwrap()
            .contains("Test Outlet")
    );

    app.rename(&key, "").unwrap();
    {
        let current = app.current();
        let source_graph = source.handle.committed_graph();
        assert!(Rc::ptr_eq(&current.derived, &source_graph));
        assert!(Rc::ptr_eq(
            &current.configuration,
            &source.handle.configuration()
        ));
        let reopened = App::open(source.handle.clone(), store.clone());
        assert!(Rc::ptr_eq(&reopened.current().derived, &current.derived));
        assert_eq!(source_graph.served[&key].description.label(), "");
    }
    assert_eq!(physical.description().label(), "");
    assert_eq!(
        app.matter_configuration().entries[0]
            .device
            .description()
            .label(),
        ""
    );
    assert!(
        !block_on(terminal.handle_line("list"))
            .unwrap()
            .unwrap()
            .contains("Test Outlet")
    );
    source.directory_name(&key, "Directory rename");
    let plan = app.plan().unwrap().unwrap();
    assert!(!plan.rebuild);
    app.apply(app.prepare(plan)).unwrap();
    let saved = store.devices().load_configuration().unwrap();
    let renamed = saved.device(&key).unwrap();
    assert_eq!(renamed.label, "");
    assert_eq!(renamed.unique_id, before.unique_id);
    assert_eq!(renamed.endpoint, before.endpoint);
    assert_eq!(renamed.configuration_version, before.configuration_version);
    drop(terminal);
    drop(app);
    drop(source);
    drop(store);

    let store = Store::open(directory.path()).unwrap();
    let restored = AppSource::new(&store, None);
    let app = App::open(restored.handle.clone(), store.clone());
    assert_eq!(
        restored.physical.as_ref().unwrap().description().label(),
        ""
    );
    assert_eq!(app.current().configuration.device(&key).unwrap().label, "");
    assert!(app.plan().unwrap().is_none());
}

#[test]
fn rename_rejects_overlong_utf8_without_changing_saved_or_served_views() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let source = AppSource::new(&store, Some(outlet()));
    let key = outlet().key().clone();
    let app = App::open(source.handle.clone(), store.clone());
    let valid = "灯".repeat(10);
    app.rename(&key, &valid).unwrap();
    let saved = store.devices().load_configuration().unwrap();
    assert!(app.rename(&key, &"灯".repeat(11)).is_err());
    assert_eq!(store.devices().load_configuration().unwrap(), saved);
    assert_eq!(*app.current().configuration, saved);
    assert_eq!(
        source.physical.as_ref().unwrap().description().label(),
        valid
    );
}

#[test]
fn failed_name_commit_keeps_the_saved_and_served_name() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let source = AppSource::new(&store, Some(outlet()));
    let key = outlet().key().clone();
    let app = Rc::new(App::open(source.handle.clone(), store.clone()));
    let before = app.current();
    let committed = app.committed.listen();
    let changed = app.listen();
    open_database(store.path()).batch_execute(
        "CREATE TRIGGER reject_name AFTER UPDATE OF settings_json ON home_configuration BEGIN SELECT RAISE(ABORT, 'injected rename failure'); END;"
    ).unwrap();
    assert!(app.rename(&key, "Changed").is_err());
    assert_eq!(
        store.devices().load_configuration().unwrap(),
        *before.configuration
    );
    assert!(Rc::ptr_eq(&app.current(), &before));
    assert!(Rc::ptr_eq(
        &before.configuration,
        &source.handle.configuration()
    ));
    assert!(Rc::ptr_eq(
        &before.derived,
        &source.handle.committed_graph()
    ));
    assert!(block_on(poll_once(committed)).is_none());
    assert!(block_on(poll_once(changed)).is_none());
    assert_eq!(
        source.physical.as_ref().unwrap().description().label(),
        "Test Outlet"
    );
    let status = status(&store);
    let terminal = Context::committed(app, &status);
    assert!(
        block_on(terminal.handle_line("list"))
            .unwrap()
            .unwrap()
            .contains("Test Outlet")
    );
}

#[test]
fn label_write_saves_the_home_once_and_leaves_device_descriptions_alone() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let source = AppSource::new(&store, Some(outlet()));
    let app = App::open(source.handle.clone(), store.clone());
    assert_one_settings_write(&store, || app.rename(outlet().key(), "Renamed").unwrap());
    assert_eq!(
        store.devices().load_configuration().unwrap().devices[0].label,
        "Renamed"
    );
}

#[test]
fn missing_home_settings_leave_the_live_label_intact() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let source = AppSource::new(&store, Some(outlet()));
    let app = App::open(source.handle.clone(), store.clone());
    let before = app.current();
    open_database(store.path())
        .batch_execute("DELETE FROM home_configuration")
        .unwrap();

    let error = app.rename(outlet().key(), "Changed").unwrap_err();
    assert!(error.to_string().contains("SQLite record is missing"));
    assert!(Rc::ptr_eq(&app.current(), &before));
    assert_eq!(
        source.physical.as_ref().unwrap().description().label(),
        "Test Outlet"
    );
}

#[test]
fn renaming_a_sensor_keeps_its_battery_capability() {
    use crate::device::{FunctionKind, MeasurementRange};

    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let sensor = crate::device::PhysicalDeviceDescription::new(
        crate::device::DeviceKey::new("xiaomi", "sensor"),
        "Sensor",
        vec![
            crate::device::FunctionDescription {
                id: "temperature:3:1001".into(),
                label: "Temperature".into(),
                kind: FunctionKind::Temperature(MeasurementRange::new(-30.0, 100.0).unwrap()),
            },
            crate::device::FunctionDescription {
                id: "humidity".into(),
                label: "Humidity".into(),
                kind: FunctionKind::Humidity(MeasurementRange::new(0.0, 100.0).unwrap()),
            },
        ],
    )
    .unwrap()
    .with_battery();
    let source = AppSource::new(&store, Some(sensor));
    let key = source.physical.as_ref().unwrap().key().clone();
    let app = App::open(source.handle.clone(), store.clone());
    app.rename(&key, "Renamed sensor").unwrap();
    let view = app.current();
    let published = &view.derived.served[&key].description;
    let physical = source.physical.as_ref().unwrap().description();
    for description in [published, &physical] {
        assert_eq!(description.label(), "Renamed sensor");
        assert!(description.has_battery());
    }
    assert!(app.plan().unwrap().is_none());
}
