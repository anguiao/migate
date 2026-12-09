use super::status;
use crate::storage::tests::database::open_database;
use crate::{
    app::App,
    device::{
        DeviceKey, FunctionDescription, FunctionKey, FunctionKind, MeasurementRange,
        PhysicalDeviceDescription, TemperatureGrid,
    },
    storage::{Store, tests::fixtures},
    terminal::bridge::Context,
    xiaomi::{adapter::tests::app_source::AppSource, capability::tests::model_fixture::native_for},
};
use diesel::{connection::SimpleConnection, prelude::*, sql_query, sql_types::Text};
use futures_lite::future::block_on;
use std::rc::Rc;

fn description(did: &str, kind: FunctionKind, id: &str) -> PhysicalDeviceDescription {
    PhysicalDeviceDescription::new(
        DeviceKey::new("xiaomi", did),
        did,
        vec![FunctionDescription {
            id: id.into(),
            label: id.into(),
            kind,
        }],
    )
    .unwrap()
}

fn setup(store: &Store) -> AppSource {
    setup_with_sensor_range(store, MeasurementRange::new(-30.0, 100.0).unwrap())
}

fn setup_with_sensor_range(store: &Store, sensor_range: MeasurementRange) -> AppSource {
    let devices = [
        description(
            "ac",
            FunctionKind::AirConditioner {
                temperature: TemperatureGrid::new(16, 30, 1).unwrap(),
                vertical_swing: true,
            },
            "air-conditioner:3",
        ),
        description(
            "sensor",
            FunctionKind::Temperature(sensor_range),
            "temperature:3:1001",
        ),
        description(
            "ac2",
            FunctionKind::AirConditioner {
                temperature: TemperatureGrid::new(16, 30, 1).unwrap(),
                vertical_swing: true,
            },
            "air-conditioner:3",
        ),
        description(
            "sensor2",
            FunctionKind::Temperature(MeasurementRange::new(-30.0, 100.0).unwrap()),
            "temperature:3:1001",
        ),
        description("outlet", FunctionKind::Outlet, "outlet:2"),
    ];
    let mut configuration = store.devices().load_configuration().unwrap();
    configuration.scope = Some(fixtures::scope());
    for (index, description) in devices.iter().enumerate() {
        let native = native_for(description);
        let mut identity = fixtures::identity(
            &native.physical_description(description.label()),
            2 + index as u16 * 2,
        );
        configuration.descriptions.push(native.raw.clone());
        identity.native = Some(native.native);
        configuration.devices.push(identity);
    }
    fixtures::save(store, &configuration);
    let source = AppSource::new(store, None);
    source.confirm_all();
    source
}

#[test]
fn changing_a_temperature_binding_updates_only_its_target_row() {
    #[derive(QueryableByName)]
    struct Written {
        #[diesel(sql_type = Text)]
        target: String,
        #[diesel(sql_type = Text)]
        sensor: String,
    }

    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let source = setup(&store);
    let app = App::open(source.handle, store.clone());
    let target = FunctionKey::new(DeviceKey::new("xiaomi", "ac"), "air-conditioner:3");
    let other = FunctionKey::new(DeviceKey::new("xiaomi", "ac2"), "air-conditioner:3");
    let sensor = FunctionKey::new(DeviceKey::new("xiaomi", "sensor"), "temperature:3:1001");
    let replacement = FunctionKey::new(DeviceKey::new("xiaomi", "sensor2"), "temperature:3:1001");
    assert!(app.bind_sensor(target.clone(), sensor.clone()).unwrap());
    assert!(app.bind_sensor(other.clone(), sensor.clone()).unwrap());

    let mut db = open_database(store.path());
    db.batch_execute(
        "CREATE TABLE writes (target TEXT NOT NULL, sensor TEXT NOT NULL) STRICT;
         CREATE TRIGGER audit_binding AFTER UPDATE ON sensor_binding
           BEGIN INSERT INTO writes VALUES (NEW.target_device_id, NEW.sensor_device_id); END;
         CREATE TRIGGER reject_binding_insert BEFORE INSERT ON sensor_binding
           BEGIN SELECT RAISE(ABORT, 'new binding'); END;
         CREATE TRIGGER reject_binding_delete BEFORE DELETE ON sensor_binding
           BEGIN SELECT RAISE(ABORT, 'deleted binding'); END;
         CREATE TRIGGER reject_description BEFORE UPDATE ON device_admission
           BEGIN SELECT RAISE(ABORT, 'description rewrite'); END;
         CREATE TRIGGER reject_metadata BEFORE UPDATE ON configuration_metadata
           BEGIN SELECT RAISE(ABORT, 'metadata rewrite'); END;",
    )
    .unwrap();
    assert!(
        app.bind_sensor(target.clone(), replacement.clone())
            .unwrap()
    );
    let rows = sql_query("SELECT target, sensor FROM writes")
        .load::<Written>(&mut db)
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].target, "ac");
    assert_eq!(rows[0].sensor, "sensor2");
    let saved = store.devices().load_configuration().unwrap();
    assert_eq!(saved.sensor_bindings[&target], replacement);
    assert_eq!(saved.sensor_bindings[&other], sensor);
}

#[test]
fn terminal_binding_persists_without_changing_published_endpoints() {
    block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let source = setup(&store);
        let app = Rc::new(App::open(source.handle.clone(), store.clone()));
        let status = status(&store);
        let terminal = Context::committed(app.clone(), &status);
        let before = app.current().configuration.clone();
        let source_event = app.listen();
        let committed_event = app.committed.listen();
        let published = app
            .matter_configuration()
            .entries
            .into_iter()
            .find(|entry| entry.device.key().id == "ac")
            .unwrap();
        let help = run(&terminal, "help").await;
        assert!(help.contains("bind-sensor TARGET_DID TARGET_FUNCTION SENSOR_DID SENSOR_FUNCTION"));
        assert!(help.contains("unbind-sensor TARGET_DID TARGET_FUNCTION"));
        let output = terminal
            .handle_line("bind-sensor ac air-conditioner:3 sensor temperature:3:1001")
            .await
            .unwrap()
            .unwrap();
        assert!(output.contains("bound"), "{output}");
        assert!(
            futures_lite::future::poll_once(committed_event)
                .await
                .is_some()
        );
        assert_eq!(
            app.current().configuration.root_version,
            before.root_version
        );
        assert_eq!(app.current().configuration.devices, before.devices);
        assert_eq!(
            app.matter_configuration()
                .entries
                .into_iter()
                .find(|entry| entry.device.key().id == "ac")
                .unwrap()
                .identity,
            published.identity
        );
        assert!(
            futures_lite::future::poll_once(source_event)
                .await
                .is_none()
        );
        assert_eq!(
            store.devices().load_configuration().unwrap(),
            *app.current().configuration
        );
        let repeated = terminal
            .handle_line("bind-sensor ac air-conditioner:3 sensor temperature:3:1001")
            .await
            .unwrap()
            .unwrap();
        assert!(repeated.contains("already bound"), "{repeated}");
    });
}

#[test]
fn binding_projects_the_source_into_the_already_published_air_conditioner() {
    block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let source = setup(&store);
        let app = Rc::new(App::open(source.handle.clone(), store.clone()));
        let status = status(&store);
        let terminal = Context::committed(app.clone(), &status);
        let published = app
            .matter_configuration()
            .entries
            .into_iter()
            .find(|entry| entry.device.key().id == "ac")
            .unwrap();
        let sensor = function(&app, "sensor", "temperature:3:1001");
        sensor.set_temperature_source_available(true);
        sensor.observe_measurement(21.5, Some(100), 200).unwrap();
        run(
            &terminal,
            "bind-sensor ac air-conditioner:3 sensor temperature:3:1001",
        )
        .await;
        let output = terminal.handle_line("status ac").await.unwrap().unwrap();
        assert!(output.contains("Target temperature"), "{output}");
        assert!(output.contains("Ambient temperature: 21.50 °C"), "{output}");
        assert!(output.contains("sensor/temperature:3:1001"), "{output}");
        assert!(output.contains("upstream time 100"), "{output}");
        assert!(matches!(
            published
                .device
                .function("air-conditioner:3")
                .unwrap()
                .snapshot()
                .ambient_temperature(),
            Some(crate::device::AmbientTemperature::Available(reading)) if reading.value == Some(21.5)
        ));
    });
}

fn function(app: &App, did: &str, id: &str) -> crate::device::Function {
    app.current()
        .devices()
        .into_iter()
        .find(|device| device.key().id == did)
        .unwrap()
        .function(id)
        .unwrap()
}

async fn run(terminal: &Context<'_>, line: &str) -> String {
    terminal.handle_line(line).await.unwrap().unwrap()
}

#[test]
fn validation_multiple_targets_and_failed_saves_preserve_existing_projections() {
    block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let source = setup(&store);
        let app = Rc::new(App::open(source.handle.clone(), store.clone()));
        let status = status(&store);
        let terminal = Context::committed(app.clone(), &status);
        let sensor = function(&app, "sensor", "temperature:3:1001");
        let second = function(&app, "sensor2", "temperature:3:1001");
        sensor.set_temperature_source_available(true);
        second.set_temperature_source_available(true);
        sensor.observe_measurement(21.0, Some(1), 2).unwrap();
        second.observe_measurement(25.0, Some(3), 4).unwrap();
        assert!(
            run(
                &terminal,
                "bind-sensor ac air-conditioner:3 sensor temperature:3:1001"
            )
            .await
            .contains("bound")
        );
        assert!(
            run(
                &terminal,
                "bind-sensor ac2 air-conditioner:3 sensor temperature:3:1001"
            )
            .await
            .contains("bound")
        );
        let saved = store.devices().load_configuration().unwrap();
        for (line, reason) in [
            (
                "bind-sensor missing air-conditioner:3 sensor temperature:3:1001",
                "Target device is not in the current home or has no current access.",
            ),
            (
                "bind-sensor ac missing sensor temperature:3:1001",
                "Target function does not exist.",
            ),
            (
                "bind-sensor outlet outlet:2 sensor temperature:3:1001",
                "Target function is not an air conditioner.",
            ),
            (
                "bind-sensor ac air-conditioner:3 missing temperature:3:1001",
                "Sensor device is not in the current home or has no current access.",
            ),
            (
                "bind-sensor ac air-conditioner:3 sensor missing",
                "Sensor function does not exist.",
            ),
            (
                "bind-sensor ac air-conditioner:3 outlet outlet:2",
                "Sensor function is not an environmental temperature function.",
            ),
            (
                "unbind-sensor missing air-conditioner:3",
                "Target device does not exist.",
            ),
            (
                "unbind-sensor ac missing",
                "Target function does not exist.",
            ),
            (
                "unbind-sensor outlet outlet:2",
                "Target function is not an air conditioner.",
            ),
        ] {
            let response = run(&terminal, line).await;
            assert!(response.contains(reason), "{line}: {response}");
            assert_eq!(store.devices().load_configuration().unwrap(), saved);
        }
        source.forbid("sensor2");
        assert!(
            run(
                &terminal,
                "bind-sensor ac air-conditioner:3 sensor2 temperature:3:1001"
            )
            .await
            .contains("no current access")
        );
        assert_eq!(store.devices().load_configuration().unwrap(), saved);
        source.allow("sensor2");
        // A failed write leaves the old relation live; repeated same-source binding is a no-op.
        open_database(store.path()).batch_execute(
            "CREATE TRIGGER reject_binding AFTER UPDATE ON sensor_binding BEGIN SELECT RAISE(ABORT, 'injected binding failure'); END;
             CREATE TRIGGER reject_unbinding AFTER DELETE ON sensor_binding BEGIN SELECT RAISE(ABORT, 'injected unbinding failure'); END;"
        ).unwrap();
        let before = app.current();
        let committed = app.committed.listen();
        let changed = app.listen();
        assert!(
            run(
                &terminal,
                "bind-sensor ac air-conditioner:3 sensor temperature:3:1001"
            )
            .await
            .contains("already bound")
        );
        assert!(
            run(
                &terminal,
                "bind-sensor ac air-conditioner:3 sensor2 temperature:3:1001"
            )
            .await
            .contains("failed")
        );
        assert!(
            run(&terminal, "unbind-sensor ac air-conditioner:3")
                .await
                .contains("failed")
        );
        assert_eq!(store.devices().load_configuration().unwrap(), saved);
        assert!(Rc::ptr_eq(&app.current(), &before));
        assert!(futures_lite::future::poll_once(committed).await.is_none());
        assert!(futures_lite::future::poll_once(changed).await.is_none());
        sensor.observe_measurement(22.0, Some(5), 6).unwrap();
        for did in ["ac", "ac2"] {
            let output = run(&terminal, &format!("status {did}")).await;
            assert!(output.contains("Ambient temperature: 22.00 °C"), "{output}");
            assert!(
                function(&app, did, "air-conditioner:3")
                    .pending_air_conditioner_commands()
                    .is_empty()
            );
        }
    });
}

#[test]
fn removing_and_readmitting_the_bound_sensor_requires_a_new_binding() {
    block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let source = setup(&store);
        let app = Rc::new(App::open(source.handle.clone(), store.clone()));
        let status = status(&store);
        let terminal = Context::committed(app.clone(), &status);
        let first = function(&app, "sensor", "temperature:3:1001");
        let second = function(&app, "sensor2", "temperature:3:1001");
        first.set_temperature_source_available(true);
        first.observe_measurement(20.0, Some(10), 11).unwrap();
        assert!(
            run(
                &terminal,
                "bind-sensor ac air-conditioner:3 sensor temperature:3:1001"
            )
            .await
            .contains("bound")
        );
        assert!(
            run(
                &terminal,
                "bind-sensor ac air-conditioner:3 sensor2 temperature:3:1001"
            )
            .await
            .contains("bound")
        );
        let output = run(&terminal, "status ac").await;
        assert!(
            output.contains("unknown (temperature source unavailable)"),
            "{output}"
        );
        second.set_temperature_source_available(true);
        second.observe_measurement(24.0, Some(12), 13).unwrap();
        assert!(
            run(&terminal, "status ac")
                .await
                .contains("Ambient temperature: 24.00 °C")
        );
        second.set_temperature_source_available(false);
        let output = run(&terminal, "status ac").await;
        assert!(
            output.contains("unknown (temperature source unavailable)"),
            "{output}"
        );
        assert!(
            output.contains("Last reading (diagnostic only): 24.00 °C"),
            "{output}"
        );
        assert!(
            output.contains("Ambient source synchronization:"),
            "{output}"
        );
        let key = DeviceKey::new("xiaomi", "sensor2");
        let before = store.devices().load_configuration().unwrap();
        source.remove("sensor2").unwrap();
        assert!(app.current().configuration.sensor_bindings.is_empty());
        assert!(
            store
                .devices()
                .load_configuration()
                .unwrap()
                .device(&key)
                .is_none()
        );
        let output = run(&terminal, "status ac").await;
        assert!(output.contains("unknown (not bound)"), "{output}");
        source.describe(description(
            "sensor2",
            FunctionKind::Temperature(MeasurementRange::new(-30.0, 100.0).unwrap()),
            "temperature:3:1001",
        ));
        source.confirm_all();
        let plan = app.plan().unwrap().unwrap();
        app.apply(app.prepare(plan)).unwrap();
        let after = store.devices().load_configuration().unwrap();
        assert_ne!(
            after.device(&key).unwrap().unique_id,
            before.device(&key).unwrap().unique_id
        );
        assert!(after.sensor_bindings.is_empty());
        assert!(
            run(&terminal, "status ac")
                .await
                .contains("unknown (not bound)")
        );
        assert!(
            run(
                &terminal,
                "bind-sensor ac air-conditioner:3 sensor2 temperature:3:1001"
            )
            .await
            .contains("bound")
        );
        let restored = function(&app, "sensor2", "temperature:3:1001");
        restored.set_temperature_source_available(true);
        let output = run(&terminal, "status ac").await;
        assert!(
            output.contains("awaiting a valid temperature reading"),
            "{output}"
        );
        restored.observe_measurement(26.0, Some(15), 16).unwrap();
        assert!(
            run(&terminal, "status ac")
                .await
                .contains("Ambient temperature: 26.00 °C")
        );
        assert!(
            run(&terminal, "unbind-sensor ac air-conditioner:3")
                .await
                .contains("unbound")
        );
        open_database(store.path()).batch_execute(
            "CREATE TRIGGER reject_repeat AFTER DELETE ON sensor_binding BEGIN SELECT RAISE(ABORT, 'unexpected write'); END;"
        ).unwrap();
        assert!(
            run(&terminal, "unbind-sensor ac air-conditioner:3")
                .await
                .contains("already unbound")
        );
        open_database(store.path())
            .batch_execute("DROP TRIGGER reject_repeat;")
            .unwrap();
        assert!(
            run(&terminal, "status ac")
                .await
                .contains("unknown (not bound)")
        );
    });
}

#[test]
fn removal_clears_the_bound_target_or_all_bindings_to_a_shared_sensor() {
    block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let source = setup(&store);
        let app = Rc::new(App::open(source.handle.clone(), store.clone()));
        let status = status(&store);
        let terminal = Context::committed(app.clone(), &status);
        let bind = |did| format!("bind-sensor {did} air-conditioner:3 sensor temperature:3:1001");
        for did in ["ac", "ac2"] {
            assert!(run(&terminal, &bind(did)).await.contains("bound"));
        }
        source.remove("ac").unwrap();
        let saved = store.devices().load_configuration().unwrap();
        assert_eq!(
            saved
                .sensor_bindings
                .keys()
                .map(|key| key.device.id.as_str())
                .collect::<Vec<_>>(),
            ["ac2"]
        );
        assert!(
            run(&terminal, "status ac2")
                .await
                .contains("sensor/temperature:3:1001")
        );
        assert!(
            run(&terminal, "unbind-sensor ac air-conditioner:3")
                .await
                .contains("Target device does not exist.")
        );

        source.describe(description(
            "ac",
            FunctionKind::AirConditioner {
                temperature: TemperatureGrid::new(16, 30, 1).unwrap(),
                vertical_swing: true,
            },
            "air-conditioner:3",
        ));
        source.confirm_all();
        app.apply(app.prepare(app.plan().unwrap().unwrap()))
            .unwrap();
        assert!(
            run(&terminal, "status ac")
                .await
                .contains("unknown (not bound)")
        );
        assert!(run(&terminal, &bind("ac")).await.contains("bound"));
        assert_eq!(
            store
                .devices()
                .load_configuration()
                .unwrap()
                .sensor_bindings
                .len(),
            2
        );
        source.remove("sensor").unwrap();
        assert!(
            store
                .devices()
                .load_configuration()
                .unwrap()
                .sensor_bindings
                .is_empty()
        );
        assert!(app.current().configuration.sensor_bindings.is_empty());
        for did in ["ac", "ac2"] {
            assert!(
                run(&terminal, &format!("status {did}"))
                    .await
                    .contains("unknown (not bound)")
            );
            assert!(
                run(&terminal, &format!("unbind-sensor {did} air-conditioner:3"))
                    .await
                    .contains("already unbound")
            );
        }
    });
}

#[test]
fn a_failure_after_deleting_identity_rolls_back_lan_and_shared_bindings() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let source = setup(&store);
    let app = App::open(source.handle.clone(), store.clone());
    let sensor = FunctionKey::new(DeviceKey::new("xiaomi", "sensor"), "temperature:3:1001");
    for did in ["ac", "ac2"] {
        let ac = FunctionKey::new(DeviceKey::new("xiaomi", did), "air-conditioner:3");
        assert!(app.bind_sensor(ac, sensor.clone()).unwrap());
    }
    let before = store.devices().load_configuration().unwrap();
    let lan = crate::storage::LanRecord {
        scope: before.scope.clone().unwrap(),
        did: sensor.device.id.clone(),
        model: before
            .device(&sensor.device)
            .unwrap()
            .native
            .as_ref()
            .unwrap()
            .model()
            .into(),
        address: [192, 0, 2, 1].into(),
        token: crate::xiaomi::lan::Token::from_bytes([9; 16]),
    };
    store.lan().save(&lan).unwrap();
    let mut db = open_database(store.path());
    db.batch_execute(
        "CREATE TRIGGER fail_after_identity AFTER DELETE ON device_identity WHEN OLD.device_id = 'sensor'
         BEGIN SELECT RAISE(ABORT, 'injected'); END;",
    ).unwrap();
    let error = source.remove(&lan.did).unwrap_err();
    assert!(error.to_string().contains("withdraw device sources"));
    assert!(app.is_stopped());
    assert!(app.matter_configuration().entries.is_empty());
    assert_eq!(store.devices().load_configuration().unwrap(), before);
    assert_eq!(
        store.lan().load(&lan.scope, &lan.did).unwrap(),
        Some(lan.clone())
    );
    db.batch_execute("DROP TRIGGER fail_after_identity")
        .unwrap();

    let restored = AppSource::new(&store, None);
    let app = App::open(restored.handle.clone(), store.clone());
    assert_eq!(*app.current().configuration, before);
    assert!(app.current().published_device(&sensor.device).is_some());
    restored.remove(&lan.did).unwrap();
    assert!(store.lan().load(&lan.scope, &lan.did).unwrap().is_none());
    let removed = store.devices().load_configuration().unwrap();
    assert!(removed.sensor_bindings.is_empty());
    assert!(!removed.admitted(&sensor.device));
    assert!(removed.device(&sensor.device).is_none());
}

#[test]
fn bindings_survive_restart_and_directory_changes_but_not_a_scope_change() {
    block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let source = setup(&store);
        let app = Rc::new(App::open(source.handle.clone(), store.clone()));
        let status = status(&store);
        let terminal = Context::committed(app.clone(), &status);
        let sensor = function(&app, "sensor", "temperature:3:1001");
        sensor.set_temperature_source_available(true);
        sensor.observe_measurement(18.0, Some(20), 21).unwrap();
        run(
            &terminal,
            "bind-sensor ac air-conditioner:3 sensor temperature:3:1001",
        )
        .await;
        let saved = store.devices().load_configuration().unwrap();
        let target = saved.sensor_bindings.keys().next().unwrap().clone();
        let identity = saved.device(&target.device).unwrap().clone();
        source.directory_name(&DeviceKey::new("xiaomi", "sensor"), "New name");
        let plan = app.plan().unwrap().unwrap();
        assert!(!plan.rebuild);
        app.apply(app.prepare(plan)).unwrap();
        assert_eq!(
            app.current().configuration.sensor_bindings,
            saved.sensor_bindings
        );
        assert_eq!(
            app.current().configuration.device(&target.device).unwrap(),
            &identity
        );
        drop(terminal);
        drop(app);
        drop(source);
        drop(store);

        let store = Store::open(directory.path()).unwrap();
        let source = AppSource::new(&store, None);
        source.confirm_all();
        let app = Rc::new(App::open(source.handle.clone(), store.clone()));
        let status = super::status(&store);
        let terminal = Context::committed(app.clone(), &status);
        let output = run(&terminal, "status ac").await;
        assert!(output.contains("sensor/temperature:3:1001"), "{output}");
        assert!(
            output.contains("unknown (temperature source unavailable)"),
            "{output}"
        );
        assert!(!output.contains("18.00 °C"), "{output}");
        for scope in [
            crate::configuration::Scope {
                uid: "account".into(),
                home_id: "different".into(),
            },
            crate::configuration::Scope {
                uid: "different".into(),
                home_id: "home".into(),
            },
        ] {
            source.scope(scope);
            let plan = app.plan().unwrap().unwrap();
            assert!(plan.configuration.sensor_bindings.is_empty());
        }
    });
}
