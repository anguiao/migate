use super::support::saved_relay;
use crate::storage::tests::database::open_database;
use crate::{
    app::App,
    configuration::RelayType,
    device::{Availability, DeviceRequest, RelayMode},
    matter::tests::support::PublishedRelayModel,
    storage::{Store, tests::fixtures},
    xiaomi::adapter::tests::app_source::AppSource,
};
use crate::{
    app::catalog::{Hidden, SelectionError},
    management::{
        RelayType as Mapping, Request, Target,
        device::{Change, DeviceError, DeviceResult, execute},
    },
};
use diesel::connection::SimpleConnection;
use futures_lite::future::{block_on, poll_once};
use std::rc::Rc;

#[test]
fn cold_restored_wired_relay_preserves_issuing_scope_before_new_mode_and_power_reads() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            block_on(async {
                let directory = tempfile::tempdir().unwrap();
                let store = Store::open(directory.path()).unwrap();
                let configuration = saved_relay(&store, RelayMode::Wired);
                let endpoint = configuration.relay_channels[0].endpoint;
                let unique_id = configuration.relay_channels[0].unique_id.clone();
                drop(store);

                let store = Store::open(directory.path()).unwrap();
                let mut source = AppSource::new(&store, None);
                let physical = source.physical.as_ref().unwrap();
                physical.set_availability(Availability::Available);
                assert_eq!(
                    physical
                        .function("relay:2")
                        .unwrap()
                        .snapshot()
                        .relay_mode(),
                    None
                );
                let app = Rc::new(App::open(source.handle.clone(), store.clone()));
                let model = PublishedRelayModel::new(&app, &store);
                model.check_topology(&[endpoint]);
                assert_eq!(model.label(endpoint).await, "Saved relay");
                assert_eq!(model.unique_id(endpoint).await, unique_id);
                assert!(model.power(endpoint).await.is_err());
                source.confirm_all();
                let mut invoke = Box::pin(model.invoke(endpoint, 1));
                assert!(poll_once(invoke.as_mut()).await.is_none());
                let DeviceRequest::Power(request) =
                    source.receivers[0].next_operation().await.unwrap()
                else {
                    panic!("expected power request")
                };
                assert_eq!(request.relay_home(), Some(("account", "home")));
                assert!(request.target);
                request.accept().unwrap();
                invoke.await.unwrap();
            })
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn map(app: &App, did: &str, id: &str, kind: Mapping) -> Result<DeviceResult, DeviceError> {
    execute(
        app,
        &Request::MapRelay {
            target: Target {
                device: did.into(),
                function: Some(id.into()),
            },
            kind,
        },
    )
    .await
}
#[test]
fn management_mapping_checks_authority_before_duplicates_and_failed_writes_do_not_retry() {
    block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let configuration = saved_relay(&store, RelayMode::Wireless);
        let source = AppSource::new(&store, None);
        source.confirm_all();
        let app = Rc::new(App::open(source.handle.clone(), store.clone()));
        let mut database = open_database(store.path());
        database.batch_execute("CREATE TRIGGER fail_mapping BEFORE UPDATE OF settings_json ON home_configuration BEGIN SELECT RAISE(ABORT, 'injected'); END;").unwrap();
        let before = app.current();
        let committed = app.committed.listen();
        let changed = app.listen();
        assert!(matches!(
            map(&app, "panel", "relay:2", Mapping::Switch).await,
            Ok(DeviceResult::Configured {
                change: Change::Unchanged,
                ..
            })
        ));
        assert!(matches!(
            map(&app, "panel", "relay:2", Mapping::Light).await,
            Err(DeviceError::Configuration { .. })
        ));
        assert_eq!(*app.current().configuration, configuration);
        assert_eq!(store.devices().load_configuration().unwrap(), configuration);
        assert!(Rc::ptr_eq(&app.current(), &before));
        assert!(poll_once(committed).await.is_none());
        assert!(poll_once(changed).await.is_none());
        assert!(!app.pending());
        assert!(app.plan().unwrap().is_none());
        source.forbid("panel");
        assert!(matches!(
            map(&app, "panel", "relay:2", Mapping::Switch).await,
            Err(DeviceError::Selection(SelectionError::AccessDenied { .. }))
        ));
        let DeviceResult::Show(panel) = execute(
            &app,
            &Request::Show {
                device: "panel".into(),
                verbose: true,
            },
        )
        .await
        .unwrap() else {
            panic!()
        };
        assert!(!panel.configurable);
        source.allow("panel");
        source.describe(super::outlet());
        let plan = app.plan().unwrap().unwrap();
        database.batch_execute("DROP TRIGGER fail_mapping").unwrap();
        app.apply(app.prepare(plan)).unwrap();
        source.confirm_all();
        assert!(matches!(
            map(&app, "test-outlet", "outlet:2", Mapping::Light).await,
            Err(DeviceError::Selection(SelectionError::Unsupported { .. }))
        ));
        assert!(matches!(
            map(&app, "missing", "relay:2", Mapping::Switch).await,
            Err(DeviceError::Selection(SelectionError::UnknownDevice(_)))
        ));
        assert!(matches!(
            map(&app, "panel", "relay:99", Mapping::Switch).await,
            Err(DeviceError::Selection(
                SelectionError::UnknownFunction { .. }
            ))
        ));
    });
}

#[test]
fn a_hidden_relay_mapping_is_persisted_and_published_when_it_becomes_wired() {
    block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let configuration = saved_relay(&store, RelayMode::Wireless);
        let source = AppSource::new(&store, None);
        source.confirm_all();
        let app = Rc::new(App::open(source.handle.clone(), store.clone()));
        assert!(matches!(
            map(&app, "panel", "relay:2", Mapping::Light).await,
            Ok(DeviceResult::Configured {
                change: Change::Changed,
                ..
            })
        ));
        let after = app.current().configuration.clone();
        assert_eq!(
            after.relay_channels[0].device_type,
            crate::configuration::RelayType::Light
        );
        assert_eq!(
            after.relay_channels[0].configuration_version,
            configuration.relay_channels[0].configuration_version
        );
        assert_eq!(after.root_version, configuration.root_version);
        assert!(!app.pending());
        assert!(app.plan().unwrap().is_none());
        let DeviceResult::Show(details) = execute(
            &app,
            &Request::Show {
                device: "panel".into(),
                verbose: true,
            },
        )
        .await
        .unwrap() else {
            panic!()
        };
        assert_eq!(details.device.functions[0].hidden, Some(Hidden::Wireless));
        let relay = details.functions[0].relay.as_ref().unwrap();
        assert_eq!(relay.saved_mode, Some(RelayMode::Wireless));
        assert_eq!(relay.mapping, RelayType::Light);
        assert!(matches!(
            details.functions[0].state,
            crate::device::FunctionState::Relay { mode: None, .. }
        ));
        let reopened = Store::open(directory.path()).unwrap();
        assert_eq!(reopened.devices().load_configuration().unwrap(), *after);
        assert!(matches!(
            map(&app, "panel", "relay:2", Mapping::Light).await,
            Ok(DeviceResult::Configured {
                change: Change::Unchanged,
                ..
            })
        ));
        source
            .physical
            .as_ref()
            .unwrap()
            .function("relay:2")
            .unwrap()
            .observe_relay_mode(RelayMode::Wired);
        let plan = app.plan().unwrap().unwrap();
        assert!(plan.rebuild);
        app.apply(app.prepare(plan)).unwrap();
        let published = app.matter_configuration();
        let endpoint = after.relay_channels[0].endpoint;
        let entry = published
            .entries
            .iter()
            .find(|entry| entry.identity.endpoint == endpoint)
            .unwrap();
        assert_eq!(entry.identity.unique_id, after.relay_channels[0].unique_id);
        let relay = entry.identity.relay.as_ref().unwrap();
        assert_eq!(relay.function_id, "relay:2");
        assert_eq!(relay.device_type, RelayType::Light);
    });
}

#[test]
fn mapping_rebuild_keeps_late_subscriptions_and_commits_new_source_facts() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let configuration = saved_relay(&store, RelayMode::Wired);
    let key = &configuration.relay_channels[0].key;
    let source = AppSource::new(&store, None);
    source.confirm_all();
    let app = App::open(source.handle.clone(), store.clone());
    let subscription = crate::matter::subscription_keys().start;
    let mut database = open_database(store.path());

    store
        .matter()
        .put(subscription, b"old subscription")
        .unwrap();
    assert!(app.map_relay_type(key, RelayType::Light).unwrap());
    assert_eq!(
        store.matter().get(subscription).unwrap().unwrap(),
        b"old subscription"
    );
    let mapped = store.devices().load_configuration().unwrap();
    assert_eq!(mapped.relay_channels[0].device_type, RelayType::Light);

    // The running Matter instance can still write a subscription before it stops.
    store
        .matter()
        .put(subscription, b"late subscription")
        .unwrap();
    database
        .batch_execute(
            "CREATE TRIGGER reject_rewrite BEFORE UPDATE ON home_configuration
         BEGIN SELECT RAISE(ABORT, 'already committed'); END;",
        )
        .unwrap();
    let plan = app.plan().unwrap().unwrap();
    assert!(plan.rebuild);
    app.apply(app.prepare(plan)).unwrap();
    assert_eq!(store.devices().load_configuration().unwrap(), mapped);
    assert_eq!(
        store.matter().get(subscription).unwrap().unwrap(),
        b"late subscription"
    );
    assert!(app.plan().unwrap().is_none());
    database
        .batch_execute("DROP TRIGGER reject_rewrite")
        .unwrap();

    assert!(app.map_relay_type(key, RelayType::Switch).unwrap());
    source.directory_name(&key.device, "Renamed panel");
    source
        .physical
        .as_ref()
        .unwrap()
        .function(&key.id)
        .unwrap()
        .observe_relay_mode(RelayMode::Wireless);
    store
        .matter()
        .put(subscription, b"another late subscription")
        .unwrap();
    let plan = app.plan().unwrap().unwrap();
    assert!(plan.changed && plan.rebuild);
    app.apply(app.prepare(plan)).unwrap();
    let saved = store.devices().load_configuration().unwrap();
    assert_eq!(saved.relay_channels[0].mode, Some(RelayMode::Wireless));
    assert_eq!(saved.relay_channels[0].device_type, RelayType::Switch);
    assert_eq!(saved.descriptions[0].name.as_deref(), Some("Renamed panel"));
    assert!(app.matter_configuration().entries.is_empty());
    assert_eq!(
        store.matter().get(subscription).unwrap().unwrap(),
        b"another late subscription"
    );
}

#[test]
fn a_pending_mapping_cannot_carry_subscriptions_across_a_home_change() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let configuration = saved_relay(&store, RelayMode::Wired);
    let source = AppSource::new(&store, None);
    source.confirm_all();
    let app = App::open(source.handle.clone(), store.clone());
    let key = &configuration.relay_channels[0].key;
    assert!(app.map_relay_type(key, RelayType::Light).unwrap());
    let mapped = store.devices().load_configuration().unwrap();
    let subscription = crate::matter::subscription_keys().start;
    store
        .matter()
        .put(subscription, b"last write from retiring instance")
        .unwrap();
    let next_scope = crate::configuration::Scope {
        home_id: "next home".into(),
        ..fixtures::scope()
    };
    source.scope(next_scope.clone());
    assert!(app.matter_configuration().entries.is_empty());

    let mut db = open_database(store.path());
    db.batch_execute(
        "CREATE TRIGGER fail_scope AFTER UPDATE ON home_configuration
        BEGIN SELECT RAISE(ABORT, 'injected'); END;",
    )
    .unwrap();
    let plan = app.plan().unwrap().unwrap();
    assert!(app.apply(app.prepare(plan)).is_err());
    assert_eq!(store.devices().load_configuration().unwrap(), mapped);
    assert!(store.matter().contains(subscription).unwrap());
    assert!(app.matter_configuration().entries.is_empty());
    db.batch_execute("DROP TRIGGER fail_scope").unwrap();
    let plan = app.plan().unwrap().unwrap();
    app.apply(app.prepare(plan)).unwrap();
    assert_eq!(
        store.devices().load_configuration().unwrap().scope,
        Some(next_scope)
    );
    assert!(!store.matter().contains(subscription).unwrap());
}
