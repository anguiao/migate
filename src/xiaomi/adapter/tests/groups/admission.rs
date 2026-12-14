use super::*;
use crate::storage::tests::database::open_database;
use diesel::connection::SimpleConnection;

#[test]
fn recreated_mesh_group_waits_for_its_own_description_and_gets_a_new_identity() {
    let rig = Rig::mesh_pair(true).with_group("group.old", "group.old", &["one", "two"], true);
    block_on(rig.run(|c| async move {
        c.announce();
        let old = DeviceKey::new("xiaomi", "group.old");
        let new = DeviceKey::new("xiaomi", "group.new");
        until(|| c.context.physical(&old).is_some()).await;
        let before = c.store.devices().load_configuration().unwrap();
        let original = before.device(&old).unwrap();
        let urn = original.native.as_ref().unwrap().instance_type();

        c.cloud.lock().unwrap().catalog_groups.clear();
        c.context.request_sync();
        until(|| c.context.physical(&old).is_none()).await;

        // Recreating the same pair assigns a different DID with the same group3 spec.
        let (release, gate) = flume::bounded(1);
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.catalog_groups.push(group_record(
                "group.new",
                "group.new",
                &["one", "two"],
                true,
            ));
            cloud.instance_reads.remove(urn);
            cloud.instance_gates.insert(urn.into(), gate);
        }
        c.context.request_sync();
        until(|| c.cloud.lock().unwrap().instance_reads.contains_key(urn)).await;
        let group = c.show("group.new").await;
        assert!(!group.device.published);
        assert!(group.group.unwrap().relation.is_physical);
        assert!(
            group
                .device
                .issues
                .iter()
                .any(|i| matches!(i, Issue::Pending(_)))
        );
        assert!(c.context.physical(&new).is_none());
        assert!(
            !c.store
                .devices()
                .load_configuration()
                .unwrap()
                .admitted(&new)
        );

        release.send(()).unwrap();
        until(|| c.context.physical(&new).is_some()).await;
        let after = c.store.devices().load_configuration().unwrap();
        assert!(after.device(&old).is_none());
        let recreated = after.device(&new).unwrap();
        assert_eq!(recreated.native.as_ref().unwrap().instance_type(), urn);
        assert_ne!(recreated.unique_id, original.unique_id);
        assert!(recreated.endpoint > before.max_endpoint);
    }));
}

#[test]
fn native_group_description_restarts_after_its_loading_token_is_retired() {
    let rig = Rig::virtual_ceiling_group(true);
    rig.clock
        .automatic
        .store(false, std::sync::atomic::Ordering::Relaxed);
    let urn = group_instance()["type"].as_str().unwrap().to_string();
    let (release, gate) = flume::bounded(1);
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.instance_gates.insert(urn.clone(), gate);
    }
    block_on(rig.run(|c| async move {
        until(|| c.cloud.lock().unwrap().instance_reads.get(&urn) == Some(&1)).await;
        let loading = c.context.directory.borrow().devices["group-1"]
            .loading
            .clone()
            .unwrap()
            .life;
        c.cloud.lock().unwrap().instance_gates.remove(&urn);
        let record = c.store.xiaomi().load().unwrap().unwrap();
        let previous = &record.mijia;
        let session = crate::xiaomi::mijia::MijiaSession::new(
            previous.user_id().into(),
            "replacement-session".into(),
            previous.ssecurity().into(),
            previous.user_agent().into(),
        )
        .unwrap();
        c.store
            .xiaomi()
            .update_recovery(&record.recovery.credentials, &session)
            .unwrap();
        c.context.reload_credentials();
        until_with_timeout(Duration::from_secs(2), || {
            c.context.directory.borrow().devices["group-1"]
                .loading
                .as_ref()
                .is_none_or(|current| !Rc::ptr_eq(&current.life, &loading))
        })
        .await;
        release.send(()).unwrap();
        until(|| {
            c.context
                .physical(&DeviceKey::new("xiaomi", "group-1"))
                .is_some()
        })
        .await;
        assert!(c.cloud.lock().unwrap().instance_reads[&urn] >= 2);
    }));
}

#[test]
fn native_group_cloud_permission_recovers_only_after_fresh_confirmation() {
    let rig = super::super::support::repair_rig(1, true);
    block_on(rig.run(|c| async move {
        super::super::support::repair_ready(&c).await;
        c.clock
            .automatic
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let light = function(&c.context, "group-1", "light:2");
        c.cloud.lock().unwrap().property_code = -704_012_904;
        assert!(light.execute(Command::Off).await.is_err());
        assert!(matches!(
            light.snapshot().availability,
            Availability::Unavailable(_)
        ));

        // A failed membership read retains the group but cannot restore access.
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.property_code = 0;
            cloud.catalog_groups[0]["extra"]["member_list"]["status"] = json!("invalid");
        }
        c.context.request_sync();
        until(|| {
            c.context.directory.borrow().confirmed_groups()[0]
                .error
                .is_some()
        })
        .await;
        assert!(matches!(
            light.execute(Command::Off).await,
            Err(crate::device::CommandError::Unavailable(_))
        ));
        assert_eq!(c.cloud.lock().unwrap().numeric_writes.len(), 1);

        c.cloud.lock().unwrap().catalog_groups[0]["extra"]["member_list"]["status"] = json!("1");
        c.context.request_sync();
        until(|| {
            c.context.directory.borrow().confirmed_groups()[0]
                .error
                .is_none()
        })
        .await;
        until(|| light.snapshot().availability == Availability::Available).await;
        light.execute(Command::Off).await.unwrap();
        assert_eq!(c.cloud.lock().unwrap().numeric_writes.len(), 2);
    }));
}

#[test]
fn native_group_publication_preserves_complete_configuration_on_storage_failure() {
    let rig = Rig::light_catalog(
        false,
        &["one", "two", "member-new"].map(|did| (did, "xiaomi.light.ceil04")),
        &[],
    )
    .with_group("record-1", "group-1", &["one", "two"], false);
    block_on(rig.run(|c| async move {
        c.announce();
        wait_for_group_pair(&c).await;
        let added = DeviceKey::new("xiaomi", "member-new");
        until(|| c.publication.current().published_device(&added).is_some()).await;
        let old = c.store.devices().load_configuration().unwrap();
        let key = DeviceKey::new("xiaomi", "group-1");
        assert!(old.device(&key).unwrap().native.is_some());
        assert_eq!(old.groups[0].members, ["one", "two"]);
        let derived = old.derive();
        for id in ["one", "two"] {
            let member = DeviceKey::new("xiaomi", id);
            assert!(!derived.published.contains(&member));
            assert!(c.publication.current().published_device(&member).is_none());
        }

        let mut db = open_database(c.store.path());
        db.batch_execute(
            "CREATE TRIGGER fail_configuration BEFORE UPDATE OF settings_json ON home_configuration
             WHEN EXISTS (SELECT 1 FROM json_each(NEW.settings_json, '$.groups') g,
                 json_each(g.value, '$.members') m WHERE m.value = 'member-new')
             BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .unwrap();
        c.cloud.lock().unwrap().catalog_groups[0] =
            group_record("record-1", "group-1", &["one", "two", "member-new"], false);
        c.context.request_sync();
        until(|| {
            c.context
                .directory
                .borrow()
                .group("group-1")
                .is_some_and(|group| group.membership.members == ["member-new", "one", "two"])
        })
        .await;
        until(|| c.publication.failure().is_some()).await;
        let management = crate::management::bridge::Management::new(
            c.context.diagnostics().auth,
            c.store.path().parent().unwrap().into(),
            5540,
        );
        management.publish(c.publication.clone());
        let configuration = management.status().await.configuration.unwrap();
        assert!(configuration.pending);
        assert_eq!(configuration.failure, c.publication.failure());
        assert_eq!(c.context.graph.borrow().rules, derived.rules);
        assert!(c.publication.current().published_device(&added).is_some());
        assert_eq!(c.store.devices().load_configuration().unwrap(), old);
    }));
}

#[test]
fn new_group_does_not_wait_for_a_held_member_description() {
    let rig = Rig::light_catalog(
        false,
        &[
            ("one", "xiaomi.light.ceil04"),
            ("two", "yeelink.light.light3"),
        ],
        &[],
    )
    .with_group("group-record", "group-1", &["one", "two"], false);
    let member_type = rig
        .data
        .iter()
        .find(|record| record.device().key().id == "one")
        .unwrap()
        .instance_type()
        .to_owned();
    let (release, gate) = flume::bounded::<()>(1);
    rig.cloud
        .lock()
        .unwrap()
        .instance_gates
        .insert(member_type.clone(), gate);
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| {
            c.cloud
                .lock()
                .unwrap()
                .instance_reads
                .get(&member_type)
                .copied()
                .unwrap_or(0)
                > 0
        })
        .await;
        until(|| {
            c.context
                .physical(&DeviceKey::new("xiaomi", "group-1"))
                .is_some()
        })
        .await;
        assert!(
            c.context.directory.borrow().devices["one"]
                .loading
                .is_some()
        );
        release.send(()).unwrap();
    }));
}

#[test]
fn first_binding_only_admits_and_saves_groups_listed_in_the_selected_home() {
    let rig = Rig::ceiling_pair(false)
        .with_group("own-group", "own-group", &["one", "two"], false)
        .with_group("other-group", "other-group", &["other-a", "other-b"], false);
    let (release, gate) = flume::bounded(1);
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.detail_gate = Some(gate);
        cloud.extra_home = Some(vec![
            "other-group".into(),
            "other-a".into(),
            "other-b".into(),
        ]);
    }
    block_on(rig.run(|c| async move {
        c.announce();
        let own = DeviceKey::new("xiaomi", "own-group");
        let other = DeviceKey::new("xiaomi", "other-group");
        until(|| c.context.directory.borrow().group("own-group").is_some()).await;
        assert_eq!(c.cloud.lock().unwrap().catalogs, 1);
        release.send(()).unwrap();
        until(|| c.publication.current().published_device(&own).is_some()).await;
        let saved = c.store.devices().load_configuration().unwrap();
        assert_eq!(saved.groups.len(), 1);
        assert_eq!(saved.groups[0].group_did, "own-group");
        assert_eq!(saved.groups[0].members, ["one", "two"]);
        assert!(saved.device(&other).is_none());
        assert!(c.context.directory.borrow().group("other-group").is_none());
    }));
}

fn group_with_undescribed_members() -> Rig {
    let members = ["member-a", "member-b"];
    let rig = Rig::new(false, &[]).with_group("group-record", "group-1", &members, false);
    // The home roster includes both lights but their descriptions are missing.
    rig.cloud
        .lock()
        .unwrap()
        .members
        .extend(members.map(String::from));
    rig
}

#[test]
fn missing_description_member_group_is_controllable_with_unknown_state() {
    let rig = group_with_undescribed_members();
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| {
            c.context
                .physical(&DeviceKey::new("xiaomi", "group-1"))
                .is_some()
        })
        .await;
        {
            let live = c.context.directory.borrow();
            let slot = &live.devices["group-1"];
            let record = slot.work.as_ref().unwrap();
            let cached = record.native.clone();
            assert_eq!(cached.model(), "mijia.light.group3");
            let light = cached
                .device()
                .functions()
                .iter()
                .find(|function| function.lighting().is_some())
                .unwrap();
            assert!(
                light
                    .description()
                    .capabilities()
                    .iter()
                    .any(|capability| matches!(capability, crate::device::Capability::Brightness))
            );
            assert!(light.description().capabilities().iter().any(|capability| {
                matches!(capability, crate::device::Capability::ColorTemperature(_))
            }));
            for did in ["member-a", "member-b"] {
                assert!(live.devices[did].work.is_none());
            }
            // Native group commands use cloud access; its state needs known members.
            assert!(
                live.devices["group-1"]
                    .work
                    .as_ref()
                    .is_none_or(|work| !work.test_local_attached())
            );
        }
        assert!(matches!(
            c.context.control_path("group-1"),
            Some(super::super::routing::ControlPath::Cloud(_))
        ));
        let first = c.context.directory.borrow().devices["group-1"]
            .work
            .clone()
            .unwrap();
        assert_eq!(first.physical().label(), "Native group");
        let light = first.physical().functions()[0].clone();
        assert_eq!(light.snapshot().power(), Some(Power::Unknown));
        let state = light.snapshot().lighting().unwrap();
        assert_eq!(state.brightness_percent, None);
        assert_eq!(state.temperature_kelvin, None);
        assert_eq!(state.color, None);
        assert_eq!(state.mode, None);
        light.execute(Command::On).await.unwrap();
        assert_eq!(light.snapshot().power(), Some(Power::Unknown));
        assert!(
            c.cloud
                .lock()
                .unwrap()
                .property_reads
                .iter()
                .all(|(did, _, _)| did != "group-1")
        );
    }));
}

#[test]
fn repeated_and_failed_directories_keep_the_admitted_native_group() {
    let rig = group_with_undescribed_members();
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| {
            c.context
                .physical(&DeviceKey::new("xiaomi", "group-1"))
                .is_some()
        })
        .await;
        let first = c.context.directory.borrow().devices["group-1"]
            .work
            .clone()
            .unwrap();
        for (status, failed) in [(503, true), (200, false)] {
            c.cloud.lock().unwrap().catalog_status = status;
            c.context.request_sync();
            until(|| c.context.diagnostics().catalog_problem.is_some() == failed).await;
            let live = c.context.directory.borrow();
            let slot = &live.devices["group-1"];
            assert!(Rc::ptr_eq(slot.work.as_ref().unwrap(), &first));
            assert!(slot.cloud_access.is_some());
        }
    }));
}
