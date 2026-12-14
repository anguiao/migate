use super::*;
use crate::storage::tests::database::open_database;
use diesel::connection::SimpleConnection;

#[test]
fn configured_runtime_rebuilds_only_for_configuration_and_keeps_committed_state() {
    let rig = Rig::light_catalog(
        false,
        &[
            ("one", "yeelink.light.strip6"),
            ("other", "yeelink.light.light3"),
        ],
        &["two"],
    )
    .with_group("record-1", "group-1", &["one", "other"], false)
    .with_stall_timeout(Duration::from_secs(15));
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.online.insert("two".into());
        for (piid, value) in [(1, json!(false)), (2, json!(50)), (3, json!(3000))] {
            cloud.raw_values.insert(("group-1".into(), 2, piid), value);
        }
    }
    block_on(rig.run_result_without_publication(check_rebuilds)).unwrap();
}

async fn check_rebuilds(c: Control) {
    c.announce();
    until(|| {
        c.context
            .directory
            .borrow()
            .group("group-1")
            .is_some_and(|group| group.active && group.membership.members == ["one", "other"])
    })
    .await;
    let port = free_udp_port();
    let store = c.store.clone();
    let report = crate::xiaomi::auth::AuthReport::for_test(
        crate::xiaomi::auth::AuthenticationState::NotSignedIn,
        None,
        crate::xiaomi::auth::CertificateUpdate::NotNeeded,
        0,
    );
    let management = crate::management::bridge::Management::new(
        report,
        store.path().parent().unwrap().into(),
        port,
    );
    let handle = crate::xiaomi::adapter::SourceHandle(c.context.clone());
    let runner_starts = Cell::new(0);
    let runtime = management.run_test_source(&store, port, handle, future::pending(), |event| {
        if matches!(event, crate::matter::PairingEvent::Opened { .. }) {
            runner_starts.set(runner_starts.get() + 1);
        }
        Ok(())
    });
    let assertions = async {
        let group = DeviceKey::new("xiaomi", "group-1");
        let two = DeviceKey::new("xiaomi", "two");
        wait_for_group_pair(&c).await;
        until(|| store.devices().load_configuration().unwrap().admitted(&two)).await;
        until(|| runtime_socket_live(port)).await;
        let version = || store.devices().load_configuration().unwrap().root_version;
        let root_before = version();
        let group_before = store
            .devices()
            .load_configuration()
            .unwrap()
            .device(&group)
            .cloned()
            .unwrap();
        let two_before = c.context.physical(&two).unwrap();
        let app = management.app().unwrap();
        let device_ids = || {
            Catalog::new(&app)
                .list(None, None, false)
                .devices
                .into_iter()
                .map(|device| device.did)
                .collect::<BTreeSet<_>>()
        };
        let report = show_device(&app, "group-1").await;
        assert_eq!(report.root_version, root_before);
        assert_eq!(report.group.unwrap().relation.members, ["one", "other"]);
        assert_eq!(
            device_ids(),
            BTreeSet::from(["group-1", "one", "other", "two"].map(String::from))
        );
        let member = show_device(&app, "one").await;
        assert_eq!(member.device.name, "name one");
        assert!(!member.device.published);

        let initial_starts = runner_starts.get();

        // Phase 1: a pure relation change rebuilds but must not bump any
        // configuration version. The unresolved member has no source device.
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.members.push("member-a".into());
            cloud.catalog_groups[0] =
                group_record("record-1", "group-1", &["one", "other", "member-a"], false);
        }
        c.context.request_sync();
        until(|| {
            store
                .devices()
                .load_configuration()
                .unwrap()
                .groups
                .first()
                .is_some_and(|relation| relation.members.iter().any(|m| m == "member-a"))
        })
        .await;
        until(|| runtime_socket_live(port)).await;
        until(|| runner_starts.get() > initial_starts).await;
        assert_eq!(version(), root_before);
        let report = show_device(&app, "group-1").await;
        assert_eq!(report.root_version, root_before);
        assert_eq!(
            report.group.unwrap().relation.members,
            ["member-a", "one", "other"]
        );
        assert_eq!(
            device_ids(),
            BTreeSet::from(["group-1", "member-a", "one", "other", "two"].map(String::from))
        );
        let group_after_relation = store
            .devices()
            .load_configuration()
            .unwrap()
            .device(&group)
            .cloned()
            .unwrap();
        assert_eq!(
            group_after_relation.configuration_version,
            group_before.configuration_version
        );
        // The unchanged outlet keeps serving through the rebuild.
        let two_after_relation = c.context.physical(&two).unwrap();
        assert!(two_before.same_instance(&two_after_relation));
        assert_eq!(two_before.label(), two_after_relation.label());

        // A real active group light action is cancelled when the runner is
        // dropped for the next rebuild.
        let (id, _) = {
            let live = c.context.directory.borrow();
            let record = live.devices["group-1"].work.as_ref().unwrap();
            let cached = record.native.clone();
            let light = cached
                .device()
                .functions()
                .iter()
                .find(|function| function.lighting().is_some())
                .unwrap();
            (light.description().id.clone(), light.power().unwrap())
        };
        let light = function(&c.context, "group-1", &id);
        let action = light
            .begin_light_action(
                crate::device::LightTarget::brightness(Some(true), 70.0)
                    .expect("valid test target"),
                false,
            )
            .unwrap();
        action.accepted().await.unwrap();
        let token = action.token();
        assert!(light.light_action_current(token));

        // Strip6 gains color temperature as the unresolved member leaves.
        c.cloud.lock().unwrap().catalog_groups[0] =
            group_record("record-1", "group-1", &["one", "other"], false);
        c.upgrade_strip6();
        until(|| {
            let saved = store.devices().load_configuration().unwrap();
            saved.root_version > root_before
                && saved
                    .groups
                    .iter()
                    .any(|relation| relation.members == ["one", "other"])
        })
        .await;
        assert!(
            !light.light_action_current(token),
            "the rebuild cancelled the active light action"
        );
        until(|| runtime_socket_live(port)).await;
        assert_eq!(version(), root_before + 1);
        let group_after_bounds = store
            .devices()
            .load_configuration()
            .unwrap()
            .device(&group)
            .cloned()
            .unwrap();
        assert_eq!(
            group_after_bounds.configuration_version,
            group_before.configuration_version + 1
        );
        assert_eq!(group_after_bounds.unique_id, group_before.unique_id);
        assert_eq!(group_after_bounds.endpoint, group_before.endpoint);
        let root_settled = version();
        let assert_group = |report: &Details| {
            assert_eq!(report.root_version, root_settled);
            assert_eq!(
                report.identity.as_ref().unwrap().configuration_version,
                group_after_bounds.configuration_version
            );
            assert_eq!(
                report.group.as_ref().unwrap().relation.members,
                ["one", "other"]
            );
            assert!(report.functions.iter().any(|f| matches!(
                f.capabilities,
                Capabilities::Light {
                    temperature_kelvin: Some((2700, 6500)),
                    ..
                }
            )));
        };
        assert_group(&*show_device(&app, "group-1").await);
        assert!(app.failure().is_none());
        let committed_list = device_ids();

        // The unchanged outlet still accepts real control after the
        // rebuild: an On/Off round trip reaches the source as property
        // writes for did "two".
        c.cloud.lock().unwrap().property_writes.clear();
        for on in [true, false] {
            let request = Request::SetPower {
                target: Target {
                    device: "two".into(),
                    function: Some("outlet:2".into()),
                },
                on,
            };
            assert!(matches!(
                execute(&app, &request).await.unwrap(),
                DeviceResult::Accepted(_)
            ));
            until(|| {
                c.cloud
                    .lock()
                    .unwrap()
                    .property_writes
                    .iter()
                    .any(|(did, _, _, value, _)| did == "two" && *value == on)
            })
            .await;
        }

        // Ordinary state changes do not rebuild or touch the socket.
        let starts = runner_starts.get();
        light
            .observe_light(crate::device::LightPatch {
                power: Some(true),
                ..Default::default()
            })
            .unwrap();
        c.context.changed.notify(usize::MAX);
        async_io::Timer::after(Duration::from_millis(20)).await;
        assert_eq!(runner_starts.get(), starts);
        assert_eq!(version(), root_settled);
        assert!(runtime_socket_live(port));

        // A failed save keeps the whole committed configuration and only
        // records the retryable failure.
        let mut db = open_database(store.path());
        db.batch_execute(
                "CREATE TRIGGER fail_group BEFORE UPDATE OF settings_json ON home_configuration
                 WHEN json_extract(OLD.settings_json, '$.groups') != json_extract(NEW.settings_json, '$.groups')
                 BEGIN SELECT RAISE(ABORT, 'injected'); END;",
            )
            .unwrap();
        let before_failure = runner_starts.get();
        c.cloud.lock().unwrap().catalog_groups[0] =
            group_record("record-1", "group-1", &["one", "other", "member-a"], false);
        c.context.request_sync();
        until(|| runner_starts.get() > before_failure).await;
        until(|| runtime_socket_live(port)).await;
        assert_eq!(version(), root_settled);
        assert_eq!(
            c.context.graph.borrow().rules["group-1"]
                .members
                .iter()
                .map(|member| member.device.id.as_str())
                .collect::<Vec<_>>(),
            ["one", "other"]
        );
        let group_after_failure = store
            .devices()
            .load_configuration()
            .unwrap()
            .device(&group)
            .cloned()
            .unwrap();
        assert_eq!(
            group_after_failure.configuration_version,
            group_after_bounds.configuration_version
        );
        assert_eq!(group_after_failure.unique_id, group_before.unique_id);
        assert_eq!(group_after_failure.endpoint, group_before.endpoint);
        assert_group(&*show_device(&app, "group-1").await);
        assert!(app.pending());
        let failure = app.failure().unwrap();
        assert!(failure.contains("commit bridge configuration"), "{failure}");
        assert_eq!(device_ids(), committed_list);
        Ok::<(), crate::RuntimeError>(())
    };
    future::or(runtime, assertions).await.unwrap();
}

#[test]
fn failed_source_wins_before_configured_startup_commits() {
    let rig = Rig::new(false, &["one"]);
    block_on(rig.run_result_without_publication(|c| async move {
        c.announce();
        until(|| {
            let live = c.context.directory.borrow();
            live.scope.is_some()
                && live.devices.get("one").is_some_and(|slot| {
                    slot.latest_description
                        .as_ref()
                        .is_some_and(|source| source.native.is_some())
                })
        })
        .await;
        let port = free_udp_port();
        let store = c.store.clone();
        let report = crate::xiaomi::auth::AuthReport::for_test(
            crate::xiaomi::auth::AuthenticationState::NotSignedIn,
            None,
            crate::xiaomi::auth::CertificateUpdate::NotNeeded,
            0,
        );
        let management = crate::management::bridge::Management::new(
            report,
            store.path().parent().unwrap().into(),
            port,
        );
        let handle = crate::xiaomi::adapter::SourceHandle(c.context.clone());
        let before = store.devices().load_configuration().unwrap();
        let paired = Rc::new(Cell::new(false));
        let paired_flag = paired.clone();
        let error = management
            .run_test_source(
                &store,
                port,
                handle,
                async { Err("source failed before startup".into()) },
                move |_| {
                    paired_flag.set(true);
                    Ok(())
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "source failed before startup");
        assert!(!paired.get(), "a failed source must not start pairing");
        let after = store.devices().load_configuration().unwrap();
        assert_eq!(after.root_version, before.root_version);
        assert_eq!(after.devices, before.devices);
        assert_eq!(after, before);
        assert!(
            store
                .devices()
                .load_configuration()
                .unwrap()
                .device(&DeviceKey::new("xiaomi", "one"))
                .cloned()
                .is_none(),
            "a failed source must not publish any device"
        );
    }))
    .unwrap();
}
