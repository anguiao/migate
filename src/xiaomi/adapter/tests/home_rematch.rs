use super::*;
use crate::{
    configuration::RelayType,
    device::{AmbientTemperature, FunctionKey},
    matter::subscription_keys,
    storage::{XiaomiRecord, tests::database::open_database},
};
use diesel::{connection::SimpleConnection, prelude::*, sql_query, sql_types::BigInt};

fn waiting_for_home(store: &Store) -> bool {
    #[derive(QueryableByName)]
    struct Waiting {
        #[diesel(sql_type = BigInt)]
        waiting_for_home: i64,
    }

    sql_query("SELECT waiting_for_home FROM home_configuration")
        .get_result::<Waiting>(&mut open_database(store.path()))
        .unwrap()
        .waiting_for_home
        == 1
}

fn restart_after_logout(rig: &mut Rig) {
    let record = rig.store.xiaomi().load().unwrap().unwrap();
    log_out(&rig.store);
    rig.store = Store::open(rig.directory.path()).unwrap();
    log_in(&rig.store, &record);
    (rig.source, rig.ready) = rig.reopen_adapter();
}

fn log_out(store: &Store) {
    crate::terminal::auth::logout(&store.xiaomi(), std::io::sink()).unwrap();
}

fn log_in(store: &Store, record: &XiaomiRecord) {
    store
        .xiaomi()
        .commit_login(
            &record.recovery.credentials,
            &record.mijia,
            &record.ha.client_uuid,
            &record.ha.authorization,
        )
        .unwrap();
    assert!(store.xiaomi().load().unwrap().unwrap().hub.is_none());
}

fn announce_home(c: &Control, home: &str, hub: u64) {
    c.events
        .send(home_announcement(
            c.listener.get_ref().local_addr().unwrap(),
            &c.uid,
            home,
            home,
            hub,
        ))
        .unwrap();
}

#[test]
fn restarted_rematch_waits_for_one_owned_home_and_restores_the_original_identity() {
    let mut rig = Rig::new(true, &["one"]);
    let key = DeviceKey::new("xiaomi", "one");
    let mut before = rig.store.devices().load_configuration().unwrap();
    before
        .devices
        .iter_mut()
        .find(|device| device.key == key)
        .unwrap()
        .label = "Saved name".into();
    rig.store.devices().save_settings(&before).unwrap();
    let subscription = subscription_keys().start;
    rig.store
        .matter()
        .put(subscription, b"old subscription")
        .unwrap();
    restart_after_logout(&mut rig);
    rig.cloud.lock().unwrap().extra_home = Some(vec!["one".into()]);

    block_on(rig.run(|c| async move {
        assert!(c.publication.matter_configuration().entries.is_empty());
        assert!(c.context.physical(&key).is_none());
        until(|| c.context.diagnostics().catalog_problem.is_some()).await;
        assert!(waiting_for_home(&c.store));

        announce_home(&c, "local", 123);
        announce_home(&c, "other", 124);
        until(|| {
            c.context
                .diagnostics()
                .catalog_problem
                .as_deref()
                .is_some_and(|problem| problem.contains("multiple owned Xiaomi homes"))
        })
        .await;
        assert!(c.publication.matter_configuration().entries.is_empty());
        assert_eq!(
            c.store.devices().load_configuration().unwrap().device(&key),
            before.device(&key)
        );
        assert!(waiting_for_home(&c.store));
        let (restarted, _) = c.reopen_adapter();
        assert!(!restarted.source_handle().has_scope());
        assert!(restarted.context.physical(&key).is_none());

        c.cloud.lock().unwrap().extra_home = None;
        c.context.request_sync();
        until(|| !waiting_for_home(&c.store) && c.context.physical(&key).is_some()).await;
        assert_eq!(c.store.devices().load_configuration().unwrap(), before);
        assert_eq!(
            c.store.matter().get(subscription).unwrap().as_deref(),
            Some(b"old subscription".as_slice())
        );
        assert_eq!(c.publication.matter_configuration().entries.len(), 1);
    }));
}

#[test]
fn returning_to_the_same_home_withdraws_departed_members_before_device_information() {
    let mut rig = Rig::new(true, &["one", "two"]);
    let before = rig.store.devices().load_configuration().unwrap();
    restart_after_logout(&mut rig);
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.members = vec!["two".into()];
        cloud.info_status = 503;
    }
    block_on(rig.run(|c| async move {
        assert!(c.publication.matter_configuration().entries.is_empty());
        announce_home(&c, "local", 123);
        until(|| {
            c.context
                .diagnostics()
                .catalog_problem
                .as_deref()
                .is_some_and(|problem| problem.contains("503"))
        })
        .await;
        let saved = c.store.devices().load_configuration().unwrap();
        assert!(!waiting_for_home(&c.store));
        let removed = DeviceKey::new("xiaomi", "one");
        let retained = DeviceKey::new("xiaomi", "two");
        assert!(saved.device(&removed).is_none() && !saved.admitted(&removed));
        assert_eq!(saved.device(&retained), before.device(&retained));
        assert_eq!(saved.max_endpoint, before.max_endpoint);
    }));
}

#[test]
fn switching_home_with_the_same_did_rolls_back_as_one_configuration() {
    let mut rig = Rig::new(true, &["one", "multi"]);
    let key = DeviceKey::new("xiaomi", "one");
    let mut before = rig.store.devices().load_configuration().unwrap();
    before
        .devices
        .iter_mut()
        .find(|device| device.key == key)
        .unwrap()
        .label = "Saved name".into();
    rig.store.devices().save_settings(&before).unwrap();
    let bridge = rig.store.load_identity().unwrap();
    let subscriptions = subscription_keys();
    rig.store
        .matter()
        .put(subscriptions.start, b"old subscription")
        .unwrap();
    rig.store
        .matter()
        .put(subscriptions.end, b"other matter data")
        .unwrap();
    restart_after_logout(&mut rig);
    let previous = crate::storage::LanRecord {
        scope: before.scope.clone().unwrap(),
        did: key.id.clone(),
        model: before
            .device(&key)
            .unwrap()
            .native
            .as_ref()
            .unwrap()
            .model()
            .into(),
        address: "192.0.2.42".parse().unwrap(),
        token: crate::xiaomi::lan::Token::from_bytes([42; 16]),
    };
    rig.store.lan().save(&previous).unwrap();
    let (release, description) = flume::bounded(1);
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.other_home = true;
        cloud.members = vec!["one".into()];
        cloud.names.insert("one".into(), "Other home name".into());
        let instance_type = before
            .device(&key)
            .unwrap()
            .native
            .as_ref()
            .unwrap()
            .instance_type();
        cloud
            .instance_gates
            .insert(instance_type.into(), description);
    }
    let mut db = open_database(rig.store.path());

    block_on(rig.run_result_without_publication(|c| async move {
        announce_home(&c, "other", 124);
        assert!(c.publication.matter_configuration().entries.is_empty());
        until(|| {
            c.cloud
                .lock()
                .unwrap()
                .instance_reads
                .values()
                .sum::<usize>()
                == 1
        })
        .await;
        assert!(c.publication.plan().unwrap().is_none());
        c.cloud.lock().unwrap().instance_gates.clear();
        release.send(()).unwrap();
        until(|| c.publication.plan().unwrap().is_some()).await;
        for operation in [
            "BEFORE UPDATE ON home_configuration",
            "BEFORE DELETE ON blobs",
        ] {
            db.batch_execute(&format!(
                "CREATE TRIGGER fail_home_switch {operation}
                 BEGIN SELECT RAISE(ABORT, 'test home switch failure'); END;"
            ))
            .unwrap();
            let plan = c.publication.plan().unwrap().unwrap();
            assert!(c.publication.apply(c.publication.prepare(plan)).is_err());
            let saved = c.store.devices().load_configuration().unwrap();
            let mut waiting = before.clone();
            waiting.waiting_for_home = true;
            assert_eq!(saved, waiting);
            assert!(c.publication.matter_configuration().entries.is_empty());
            assert_eq!(
                c.store.lan().load(&previous.scope, &key.id).unwrap(),
                Some(previous.clone())
            );
            assert_eq!(
                c.store
                    .matter()
                    .get(subscriptions.start)
                    .unwrap()
                    .as_deref(),
                Some(b"old subscription".as_slice())
            );
            db.batch_execute("DROP TRIGGER fail_home_switch").unwrap();
        }
        let plan = c.publication.plan().unwrap().unwrap();
        c.publication.apply(c.publication.prepare(plan)).unwrap();
        let saved = c.store.devices().load_configuration().unwrap();
        let next = saved.device(&key).unwrap();
        assert_eq!(saved.scope.as_ref().unwrap().home_id, "other");
        assert!(!waiting_for_home(&c.store));
        assert_eq!(saved.devices.len(), 1);
        assert!(next.endpoint > before.max_endpoint);
        assert!(
            next.functions
                .iter()
                .all(|f| f.endpoint > before.max_endpoint)
        );
        assert_ne!(next.unique_id, before.device(&key).unwrap().unique_id);
        assert_eq!(next.label, "Other home name");
        assert!(
            c.store
                .lan()
                .load(&previous.scope, &key.id)
                .unwrap()
                .is_none()
        );
        assert_eq!(c.store.matter().get(subscriptions.start).unwrap(), None);
        assert_eq!(
            c.store.matter().get(subscriptions.end).unwrap().as_deref(),
            Some(b"other matter data".as_slice())
        );
        assert_eq!(c.store.load_identity().unwrap(), bridge);
        assert_eq!(c.publication.matter_configuration().entries.len(), 1);
    }))
    .unwrap();
}

#[test]
fn empty_rematch_compares_both_the_account_and_the_home() {
    for different_account in [false, true] {
        let mut rig = Rig::new(true, &[]);
        let before = rig.store.devices().load_configuration().unwrap();
        let subscription = subscription_keys().start;
        rig.store
            .matter()
            .put(subscription, b"old subscription")
            .unwrap();
        if different_account {
            let credentials = crate::storage::tests::xiaomi_credentials("other-account");
            rig.uid = credentials.uid.clone();
            rig.cloud.lock().unwrap().home_uid = Some(rig.uid.clone());
            log_out(&rig.store);
            rig.store = Store::open(rig.directory.path()).unwrap();
            log_in(&rig.store, &credentials);
            (rig.source, rig.ready) = rig.reopen_adapter();
        } else {
            restart_after_logout(&mut rig);
        }
        block_on(rig.run(|c| async move {
            assert!(waiting_for_home(&c.store));
            announce_home(&c, "local", 123);
            until(|| !waiting_for_home(&c.store)).await;
            let saved = c.store.devices().load_configuration().unwrap();
            assert_eq!(saved.scope, Some(scope(&c.uid)));
            assert!(saved.devices.is_empty());
            assert_eq!(saved.max_endpoint, before.max_endpoint);
            assert_eq!(saved.root_version, before.root_version);
            assert_eq!(
                c.store.matter().contains(subscription).unwrap(),
                !different_account
            );
        }));
    }
}

fn configured_devices() -> Rig {
    let panel = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/miot/zimi-dhkg05.json"
    ))
    .unwrap();
    let ac = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/miot/lumi-mcn04.json"
    ))
    .unwrap();
    Rig::custom_lights(&[
        ("one", "zimi.switch.dhkg05", panel),
        ("ac", "lumi.acpartner.mcn04", ac),
        (
            "sensor",
            "miaomiaoce.sensor_ht.t6",
            sensor_native("sensor").raw.instance,
        ),
    ])
}

#[test]
fn only_a_match_to_the_current_binding_restores_relay_and_sensor_settings() {
    let rig = configured_devices();
    let directory = rig.directory.clone();
    let panel = DeviceKey::new("xiaomi", "one");
    let relay = FunctionKey::new(panel.clone(), "relay:2");
    let ac = FunctionKey::new(DeviceKey::new("xiaomi", "ac"), "air-conditioner:3");
    let sensor = FunctionKey::new(DeviceKey::new("xiaomi", "sensor"), "temperature:3:1001");
    block_on(rig.run(|c| {
        let (panel, relay, ac, sensor) = (&panel, &relay, &ac, &sensor);
        async move {
            until(|| {
                c.context.directory.borrow().scope_valid()
                    && !c
                        .publication
                        .current()
                        .configuration
                        .relay_channels
                        .is_empty()
            })
            .await;
            c.publication.rename(panel, "Saved panel").unwrap();
            assert!(
                c.publication
                    .map_relay_type(relay, RelayType::Light)
                    .unwrap()
            );
            assert!(
                c.publication
                    .bind_sensor(ac.clone(), sensor.clone())
                    .unwrap()
            );
        }
    }));

    let mut saved = Store::open(directory.path())
        .unwrap()
        .devices()
        .load_configuration()
        .unwrap();
    for (home, retained) in [("local", true), ("other", false), ("local", false)] {
        let mut rig = configured_devices();
        let credentials = rig.store.xiaomi().load().unwrap().unwrap();
        rig.store = Store::open(directory.path()).unwrap();
        log_out(&rig.store);
        log_in(&rig.store, &credentials);
        (rig.source, rig.ready) = rig.reopen_adapter();
        rig.directory = directory.clone();
        {
            let mut cloud = rig.cloud.lock().unwrap();
            cloud.other_home = home == "other";
            cloud
                .names
                .insert(panel.id.clone(), format!("Panel in {home}"));
        }

        block_on(rig.run(|c| {
            let (panel, relay, ac, sensor) = (&panel, &relay, &ac, &sensor);
            let saved = &mut saved;
            async move {
                assert!(c.publication.matter_configuration().entries.is_empty());
                announce_home(&c, home, 123);
                until(|| !c.publication.current().configuration.waiting_for_home).await;
                let current = c.publication.current();
                let configuration = &current.configuration;
                let published = configuration.device(panel).unwrap();
                let channel = configuration
                    .relay_channels
                    .iter()
                    .find(|channel| &channel.key == relay)
                    .unwrap();
                let indoor = function(&c.context, &ac.device.id, &ac.id);
                if retained {
                    assert_eq!(**configuration, *saved);
                    assert_eq!(channel.device_type, RelayType::Light);
                    assert_eq!(configuration.sensor_bindings.get(ac), Some(sensor));
                    assert_eq!(
                        indoor.snapshot().ambient_temperature(),
                        Some(AmbientTemperature::SourceUnavailable)
                    );
                } else {
                    assert_eq!(configuration.scope.as_ref().unwrap().home_id, home);
                    assert_eq!(published.label, format!("Panel in {home}"));
                    for device in &configuration.devices {
                        assert!(device.endpoint > saved.max_endpoint);
                        assert_ne!(
                            device.unique_id,
                            saved.device(&device.key).unwrap().unique_id
                        );
                    }
                    let old_channel = saved
                        .relay_channels
                        .iter()
                        .find(|channel| &channel.key == relay)
                        .unwrap();
                    assert_ne!(channel.unique_id, old_channel.unique_id);
                    assert_eq!(channel.device_type, RelayType::Switch);
                    assert!(configuration.sensor_bindings.is_empty());
                    assert_eq!(
                        indoor.snapshot().ambient_temperature(),
                        Some(AmbientTemperature::Unbound)
                    );
                }
                *saved = (**configuration).clone();
            }
        }));
    }
}
