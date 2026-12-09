use super::{outlet, status};
use crate::storage::tests::database::open_database;
use crate::{
    app::App, storage::Store, terminal::bridge::Context,
    xiaomi::adapter::tests::app_source::AppSource,
};
use diesel::{connection::SimpleConnection, prelude::*, sql_query, sql_types::Text};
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
        "CREATE TRIGGER reject_name AFTER UPDATE OF label ON device_identity BEGIN SELECT RAISE(ABORT, 'injected rename failure'); END;"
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
fn rename_updates_only_the_selected_device_label_column() {
    #[derive(QueryableByName)]
    struct Written {
        #[diesel(sql_type = Text)]
        device_id: String,
    }

    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let source = AppSource::new(&store, Some(outlet()));
    let app = App::open(source.handle.clone(), store.clone());
    let mut db = open_database(store.path());
    db.batch_execute(
        "CREATE TABLE writes (device_id TEXT NOT NULL) STRICT;
         CREATE TRIGGER audit_label AFTER UPDATE OF label ON device_identity
           BEGIN INSERT INTO writes VALUES (NEW.device_id); END;
         CREATE TRIGGER reject_identity BEFORE UPDATE OF source, device_id, unique_id, endpoint,
           configuration_version ON device_identity BEGIN SELECT RAISE(ABORT, 'identity rewrite'); END;
         CREATE TRIGGER reject_description BEFORE UPDATE ON device_admission
           BEGIN SELECT RAISE(ABORT, 'description rewrite'); END;
         CREATE TRIGGER reject_metadata BEFORE UPDATE ON configuration_metadata
           BEGIN SELECT RAISE(ABORT, 'metadata rewrite'); END;",
    )
    .unwrap();
    app.rename(outlet().key(), "Renamed").unwrap();
    let written = sql_query("SELECT device_id FROM writes")
        .load::<Written>(&mut db)
        .unwrap()
        .into_iter()
        .map(|row| row.device_id)
        .collect::<Vec<_>>();
    assert_eq!(written, [outlet().key().id.clone()]);
    assert_eq!(
        store.devices().load_configuration().unwrap().devices[0].label,
        "Renamed"
    );
}

#[test]
fn renaming_a_missing_saved_identity_keeps_the_live_view() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let source = AppSource::new(&store, Some(outlet()));
    let app = App::open(source.handle.clone(), store.clone());
    let before = app.current();
    open_database(store.path())
        .batch_execute("DELETE FROM device_identity WHERE device_id = 'test-outlet'")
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
