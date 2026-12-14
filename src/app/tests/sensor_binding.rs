use super::support::assert_one_settings_write;
use crate::storage::tests::database::open_database;
use crate::{
    app::App,
    app::catalog::{Operation, SelectionError},
    device::AmbientTemperature,
    device::{
        DeviceKey, FunctionDescription, FunctionKey, FunctionKind, MeasurementRange,
        PhysicalDeviceDescription, TemperatureGrid,
    },
    management::{
        Request, Target,
        device::{Change, DeviceError, DeviceResult, FunctionDetails, execute},
    },
    storage::{Store, tests::fixtures},
    xiaomi::{adapter::tests::app_source::AppSource, capability::tests::model_fixture::native_for},
};
use diesel::connection::SimpleConnection;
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
fn changing_a_temperature_binding_saves_one_home_row_and_no_device_descriptions() {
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

    assert_one_settings_write(&store, || {
        assert!(
            app.bind_sensor(target.clone(), replacement.clone())
                .unwrap()
        );
    });
    let saved = store.devices().load_configuration().unwrap();
    assert_eq!(saved.sensor_bindings[&target], replacement);
    assert_eq!(saved.sensor_bindings[&other], sensor);
}

#[test]
fn management_binding_persists_without_changing_published_endpoints() {
    block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let source = setup(&store);
        let app = Rc::new(App::open(source.handle.clone(), store.clone()));
        let before = app.current().configuration.clone();
        let source_event = app.listen();
        let committed_event = app.committed.listen();
        let published = app
            .matter_configuration()
            .entries
            .into_iter()
            .find(|entry| entry.device.key().id == "ac")
            .unwrap();
        configure(&app, "ac", Some("sensor"), Change::Changed).await;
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
        configure(&app, "ac", Some("sensor"), Change::Unchanged).await;
    });
}

#[test]
fn binding_projects_the_source_into_the_already_published_air_conditioner() {
    block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let source = setup(&store);
        let app = Rc::new(App::open(source.handle.clone(), store.clone()));
        let published = app
            .matter_configuration()
            .entries
            .into_iter()
            .find(|entry| entry.device.key().id == "ac")
            .unwrap();
        let sensor = function(&app, "sensor", "temperature:3:1001");
        sensor.set_temperature_source_available(true);
        sensor.observe_measurement(21.5, Some(100), 200).unwrap();
        configure(&app, "ac", Some("sensor"), Change::Changed).await;
        assert_eq!(
            ac(&app, "ac").await.source.unwrap().key,
            FunctionKey::new(DeviceKey::new("xiaomi", "sensor"), "temperature:3:1001")
        );
        assert!(
            matches!(ac(&app,"ac").await.ambient,Some(AmbientTemperature::Available(reading)) if reading.value==Some(21.5)&&reading.source_time==Some(100))
        );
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

fn target(did: &str, id: &str) -> Target {
    Target {
        device: did.into(),
        function: Some(id.into()),
    }
}
fn binding(did: &str, sensor: Option<&str>) -> Request {
    let target_ac = target(did, "air-conditioner:3");
    match sensor {
        Some(sensor) => Request::Bind {
            target: target_ac,
            source: target(sensor, "temperature:3:1001"),
        },
        None => Request::Unbind { target: target_ac },
    }
}
async fn configure(app: &App, did: &str, sensor: Option<&str>, expected: Change) {
    let DeviceResult::Configured { change, target, .. } =
        execute(app, &binding(did, sensor)).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(change, expected);
    assert_eq!(
        target,
        FunctionKey::new(DeviceKey::new("xiaomi", did), "air-conditioner:3")
    );
}
async fn ac(app: &App, did: &str) -> FunctionDetails {
    let DeviceResult::Show(details) = execute(
        app,
        &Request::Show {
            device: did.into(),
            verbose: true,
        },
    )
    .await
    .unwrap() else {
        panic!()
    };
    details
        .functions
        .into_iter()
        .find(|f| f.id == "air-conditioner:3")
        .unwrap()
}

#[test]
fn validation_multiple_targets_and_failed_saves_preserve_existing_projections() {
    block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let source = setup(&store);
        let app = Rc::new(App::open(source.handle.clone(), store.clone()));
        let sensor = function(&app, "sensor", "temperature:3:1001");
        let second = function(&app, "sensor2", "temperature:3:1001");
        sensor.set_temperature_source_available(true);
        second.set_temperature_source_available(true);
        sensor.observe_measurement(21.0, Some(1), 2).unwrap();
        second.observe_measurement(25.0, Some(3), 4).unwrap();
        configure(&app, "ac", Some("sensor"), Change::Changed).await;
        configure(&app, "ac2", Some("sensor"), Change::Changed).await;
        let saved = store.devices().load_configuration().unwrap();
        let missing = |did: &str| SelectionError::UnknownDevice(did.into());
        let missing_function = |did: &str| SelectionError::UnknownFunction {
            did: did.into(),
            function: "missing".into(),
        };
        let unsupported = |operation| SelectionError::Unsupported {
            did: "outlet".into(),
            function: Some("outlet:2".into()),
            operation,
        };
        for (target, error) in [
            (target("missing", "air-conditioner:3"), missing("missing")),
            (target("ac", "missing"), missing_function("ac")),
            (
                target("outlet", "outlet:2"),
                unsupported(Operation::SensorTarget),
            ),
        ] {
            for request in [
                Request::Bind {
                    target: target.clone(),
                    source: Target {
                        device: "sensor".into(),
                        function: None,
                    },
                },
                Request::Unbind { target },
            ] {
                assert_eq!(
                    execute(&app, &request).await,
                    Err(DeviceError::Selection(error.clone()))
                );
                assert_eq!(store.devices().load_configuration().unwrap(), saved);
            }
        }
        for (source, error) in [
            (target("missing", "temperature:3:1001"), missing("missing")),
            (target("sensor", "missing"), missing_function("sensor")),
            (
                target("outlet", "outlet:2"),
                unsupported(Operation::SensorSource),
            ),
        ] {
            let request = Request::Bind {
                target: target("ac", "air-conditioner:3"),
                source,
            };
            assert_eq!(
                execute(&app, &request).await,
                Err(DeviceError::Selection(error))
            );
            assert_eq!(store.devices().load_configuration().unwrap(), saved);
        }
        source.forbid("sensor2");
        assert_eq!(
            execute(&app, &binding("ac", Some("sensor2"))).await,
            Err(DeviceError::Selection(SelectionError::AccessDenied {
                did: "sensor2".into()
            }))
        );
        assert_eq!(store.devices().load_configuration().unwrap(), saved);
        source.allow("sensor2");
        // A failed write leaves the old relation live; repeated same-source binding is a no-op.
        open_database(store.path()).batch_execute(
            "CREATE TRIGGER reject_binding AFTER UPDATE ON home_configuration BEGIN SELECT RAISE(ABORT, 'injected binding failure'); END;"
        ).unwrap();
        let before = app.current();
        let committed = app.committed.listen();
        let changed = app.listen();
        configure(&app, "ac", Some("sensor"), Change::Unchanged).await;
        for sensor in [Some("sensor2"), None] {
            assert!(matches!(
                execute(&app, &binding("ac", sensor)).await,
                Err(DeviceError::Configuration { .. })
            ));
        }
        assert_eq!(store.devices().load_configuration().unwrap(), saved);
        assert!(Rc::ptr_eq(&app.current(), &before));
        assert!(futures_lite::future::poll_once(committed).await.is_none());
        assert!(futures_lite::future::poll_once(changed).await.is_none());
        sensor.observe_measurement(22.0, Some(5), 6).unwrap();
        for did in ["ac", "ac2"] {
            assert!(
                matches!(ac(&app,did).await.ambient,Some(AmbientTemperature::Available(reading)) if reading.value==Some(22.0))
            );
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
        let first = function(&app, "sensor", "temperature:3:1001");
        let second = function(&app, "sensor2", "temperature:3:1001");
        first.set_temperature_source_available(true);
        first.observe_measurement(20.0, Some(10), 11).unwrap();
        configure(&app, "ac", Some("sensor"), Change::Changed).await;
        configure(&app, "ac", Some("sensor2"), Change::Changed).await;
        assert_eq!(
            ac(&app, "ac").await.ambient,
            Some(AmbientTemperature::SourceUnavailable)
        );
        second.set_temperature_source_available(true);
        second.observe_measurement(24.0, Some(12), 13).unwrap();
        assert!(
            matches!(ac(&app,"ac").await.ambient,Some(AmbientTemperature::Available(reading)) if reading.value==Some(24.0))
        );
        second.set_temperature_source_available(false);
        assert_eq!(
            ac(&app, "ac").await.ambient,
            Some(AmbientTemperature::SourceUnavailable)
        );
        let source_detail = ac(&app, "ac").await.source.unwrap();
        assert_eq!(source_detail.last_reading.unwrap().value, Some(24.0));
        assert!(source_detail.communication.is_some());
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
        assert_eq!(
            ac(&app, "ac").await.ambient,
            Some(AmbientTemperature::Unbound)
        );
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
        assert_eq!(
            ac(&app, "ac").await.ambient,
            Some(AmbientTemperature::Unbound)
        );
        configure(&app, "ac", Some("sensor2"), Change::Changed).await;
        let restored = function(&app, "sensor2", "temperature:3:1001");
        restored.set_temperature_source_available(true);
        assert_eq!(
            ac(&app, "ac").await.ambient,
            Some(AmbientTemperature::AwaitingReading)
        );
        restored.observe_measurement(26.0, Some(15), 16).unwrap();
        assert!(
            matches!(ac(&app,"ac").await.ambient,Some(AmbientTemperature::Available(reading)) if reading.value==Some(26.0))
        );
        configure(&app, "ac", None, Change::Changed).await;
        open_database(store.path()).batch_execute(
            "CREATE TRIGGER reject_repeat AFTER UPDATE ON home_configuration BEGIN SELECT RAISE(ABORT, 'unexpected write'); END;"
        ).unwrap();
        configure(&app, "ac", None, Change::Unchanged).await;
        open_database(store.path())
            .batch_execute("DROP TRIGGER reject_repeat;")
            .unwrap();
        assert_eq!(
            ac(&app, "ac").await.ambient,
            Some(AmbientTemperature::Unbound)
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
        for did in ["ac", "ac2"] {
            configure(&app, did, Some("sensor"), Change::Changed).await;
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
        assert_eq!(
            ac(&app, "ac2").await.source.unwrap().key,
            FunctionKey::new(DeviceKey::new("xiaomi", "sensor"), "temperature:3:1001")
        );
        assert_eq!(
            execute(&app, &binding("ac", None)).await,
            Err(DeviceError::Selection(SelectionError::UnknownDevice(
                "ac".into()
            )))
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
        assert_eq!(
            ac(&app, "ac").await.ambient,
            Some(AmbientTemperature::Unbound)
        );
        configure(&app, "ac", Some("sensor"), Change::Changed).await;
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
            assert_eq!(
                ac(&app, did).await.ambient,
                Some(AmbientTemperature::Unbound)
            );
            configure(&app, did, None, Change::Unchanged).await;
        }
    });
}

#[test]
fn failed_home_write_rolls_back_device_removal_and_shared_bindings() {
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
    let mut db = open_database(store.path());
    db.batch_execute(
        "CREATE TRIGGER fail_after_removal AFTER UPDATE OF settings_json ON home_configuration
         BEGIN SELECT RAISE(ABORT, 'injected'); END;",
    )
    .unwrap();
    let error = source.remove(&sensor.device.id).unwrap_err();
    assert!(error.to_string().contains("withdraw device sources"));
    assert!(app.is_stopped());
    assert!(app.matter_configuration().entries.is_empty());
    assert_eq!(store.devices().load_configuration().unwrap(), before);
    db.batch_execute("DROP TRIGGER fail_after_removal").unwrap();

    let restored = AppSource::new(&store, None);
    let app = App::open(restored.handle.clone(), store.clone());
    assert_eq!(*app.current().configuration, before);
    assert!(app.current().published_device(&sensor.device).is_some());
    restored.remove(&sensor.device.id).unwrap();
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
        let sensor = function(&app, "sensor", "temperature:3:1001");
        sensor.set_temperature_source_available(true);
        sensor.observe_measurement(18.0, Some(20), 21).unwrap();
        configure(&app, "ac", Some("sensor"), Change::Changed).await;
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
        drop(app);
        drop(source);
        drop(store);

        let store = Store::open(directory.path()).unwrap();
        let source = AppSource::new(&store, None);
        source.confirm_all();
        let app = Rc::new(App::open(source.handle.clone(), store.clone()));
        assert_eq!(
            ac(&app, "ac").await.source.unwrap().key,
            FunctionKey::new(DeviceKey::new("xiaomi", "sensor"), "temperature:3:1001")
        );
        assert_eq!(
            ac(&app, "ac").await.ambient,
            Some(AmbientTemperature::SourceUnavailable)
        );
        assert_eq!(
            ac(&app, "ac")
                .await
                .source
                .unwrap()
                .last_reading
                .unwrap()
                .value,
            None
        );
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
