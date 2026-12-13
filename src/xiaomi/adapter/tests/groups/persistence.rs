use super::*;
use crate::storage::tests::database::open_database;
use diesel::connection::SimpleConnection;

#[test]
fn failed_group_withdrawal_stops_the_source_and_rolls_back_its_admission() {
    let rig = Rig::virtual_ceiling_group(false);
    let store = rig.store.clone();
    let context = rig.source.context.clone();
    let before = Rc::new(RefCell::new(None));
    let saved_before = before.clone();
    let result = block_on(rig.run_result(|c| async move {
        c.announce();
        let group = DeviceKey::new("xiaomi", "group-1");
        wait_for_group_pair(&c).await;
        let physical = c.publication.current().published_device(&group).unwrap();
        *before.borrow_mut() = Some(c.store.devices().load_configuration().unwrap());
        let mut db = open_database(c.store.path());
        db.batch_execute(
            "CREATE TRIGGER fail_withdrawal AFTER DELETE ON device_admission
             BEGIN SELECT RAISE(ABORT, 'injected withdrawal failure'); END;",
        )
        .unwrap();
        c.cloud.lock().unwrap().catalog_groups[0]["extra"]["member_list"]["member_ship"] =
            json!({});
        c.context.request_sync();
        until(|| {
            matches!(
                physical.availability(),
                crate::device::Availability::Unavailable(_)
            )
        })
        .await;
        future::pending::<()>().await;
    }));
    let error = result.expect_err("a withdrawal persistence failure must stop the source");
    assert!(
        error.to_string().contains("withdraw device sources"),
        "{error}"
    );
    assert!(
        context
            .physical(&DeviceKey::new("xiaomi", "group-1"))
            .is_none()
            || context
                .directory
                .borrow()
                .devices
                .get("group-1")
                .and_then(|slot| slot.work.as_ref())
                .is_none_or(|work| work.life.is_closed()),
        "native authority must remain closed after the failed withdrawal"
    );
    assert_eq!(
        store.devices().load_configuration().unwrap(),
        saved_before.borrow_mut().take().unwrap()
    );
    assert!(context.lifetime.is_closed());
}

#[test]
fn confirmed_group_deletion_survives_failed_device_information_and_topology_commit() {
    let rig = Rig::virtual_ceiling_group(true);
    block_on(rig.run(|c| async move {
        c.announce();
        let group = DeviceKey::new("xiaomi", "group-1");
        let one = DeviceKey::new("xiaomi", "one");
        wait_for_group_pair(&c).await;
        let old = c.publication.current().published_device(&group).unwrap();
        let store = c.store.clone();
        let original = store.devices().load_configuration().unwrap();
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.catalog_groups.clear();
            cloud.info_status = 503;
        }
        c.context.request_sync();
        until(|| {
            c.context
                .diagnostics()
                .catalog_problem
                .as_deref()
                .is_some_and(|reason| reason.contains("503"))
        })
        .await;
        let withdrawn = store.devices().load_configuration().unwrap();
        assert!(!withdrawn.admitted(&group));
        assert!(withdrawn.device(&group).is_none());
        assert!(withdrawn.groups.is_empty());
        assert_eq!(withdrawn.root_version, original.root_version + 1);
        assert_eq!(withdrawn.max_endpoint, original.max_endpoint);
        assert_eq!(*c.publication.current().configuration, withdrawn);
        assert!(matches!(old.availability(), Availability::Unavailable(_)));
        assert_eq!(
            old.functions()[0].execute(Command::On).await,
            Err(crate::device::CommandError::Cancelled)
        );

        // Fail a different update after the standalone deletion committed.
        let mut db = open_database(store.path());
        db.batch_execute(
            "CREATE TRIGGER reject_neighbor AFTER UPDATE ON device_admission
             WHEN NEW.device_id = 'one' BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .unwrap();
        c.context
            .directory
            .borrow_mut()
            .devices
            .get_mut("one")
            .unwrap()
            .latest_description
            .as_mut()
            .unwrap()
            .raw
            .name = Some("Updated neighbor".into());
        c.context.stage();
        until(|| c.publication.failure().is_some()).await;
        assert_eq!(store.devices().load_configuration().unwrap(), withdrawn);

        let (restored, _) = c.reopen_adapter();
        let reopened = crate::app::App::open(restored.source_handle(), store.clone());
        assert_eq!(*reopened.current().configuration, withdrawn);
        assert!(reopened.current().published_device(&group).is_none());
        assert!(restored.context.physical(&group).is_none());
        assert!(
            !restored
                .context
                .graph
                .borrow()
                .rules
                .contains_key("group-1")
        );
        assert_eq!(
            restored.context.physical(&one).unwrap().functions()[0]
                .snapshot()
                .power(),
            Some(Power::Unknown)
        );
        assert!(reopened.current().published_device(&one).is_some());
        assert!(
            reopened
                .matter_configuration()
                .entries
                .iter()
                .all(|entry| entry.device.key() != &group)
        );
    }));
}

#[test]
fn restart_restores_group_and_hidden_member_identity_and_effective_status() {
    let rig = Rig::virtual_ceiling_group(false);
    block_on(rig.run(|c| async move {
        c.announce();
        let store = c.store.clone();
        let group = DeviceKey::new("xiaomi", "group-1");
        let one = DeviceKey::new("xiaomi", "one");
        let two = DeviceKey::new("xiaomi", "two");
        wait_for_group_pair(&c).await;
        let before = store.devices().load_configuration().unwrap();
        let group_before = before.device(&group).unwrap();
        let root_before = before.root_version;
        assert!(c.publication.current().published_device(&group).is_some());
        assert_eq!(
            c.publication.current().derived.groups["group-1"].members,
            ["one", "two"]
        );
        for member in [&one, &two] {
            assert!(before.device(member).unwrap().native.is_some());
            assert!(c.publication.current().published_device(member).is_none());
        }

        // Terminal renders the effective hidden member and its membership.
        let status = crate::terminal::AuthStatus::new(
            crate::xiaomi::auth::AuthReport::for_test(
                crate::xiaomi::auth::AuthenticationState::NotSignedIn,
                None,
                crate::xiaomi::auth::CertificateUpdate::NotNeeded,
                0,
            ),
            "/bin/migate".into(),
            "/data".into(),
        );
        let terminal = crate::terminal::bridge::Context::committed(c.publication.clone(), &status);
        let list = terminal.handle_line("list").await.unwrap().unwrap();
        let help = terminal.handle_line("help").await.unwrap().unwrap();
        assert!(help.contains(&format!(
            "Configuration: root version {}.",
            c.publication.current().configuration.root_version
        )));
        // The installed entries keep every real source ref; a hidden member
        // is a normal row marked hidden with its confirmed memberships.
        assert!(list.contains("one (name one):"), "{list}");
        assert!(list.contains("Matter: hidden or reserved;"), "{list}");
        assert!(
            list.contains("Group group-1 (virtual): published."),
            "{list}"
        );
        let detail = terminal.handle_line("status one").await.unwrap().unwrap();
        assert!(
            detail.contains("Group group-1 (virtual): published."),
            "{detail}"
        );

        // Withdraw the confirmed relation (record present, empty membership);
        // the group is reserved and both lights are published independently.
        c.cloud.lock().unwrap().catalog_groups =
            vec![group_record("record-1", "group-1", &[], false)];
        c.context.request_sync();
        until(|| {
            store
                .devices()
                .load_configuration()
                .unwrap()
                .device(&group)
                .is_some_and(|record| record.native.is_none())
        })
        .await;
        let root_after = store.devices().load_configuration().unwrap().root_version;
        assert!(root_after > root_before);
        let saved = store.devices().load_configuration().unwrap();
        let reserved = saved
            .devices
            .iter()
            .find(|record| record.key == group)
            .unwrap();
        assert!(reserved.native.is_none());
        assert_eq!(reserved.unique_id, group_before.unique_id);
        assert_eq!(reserved.endpoint, group_before.endpoint);
        assert_eq!(
            reserved.configuration_version,
            group_before.configuration_version + 1
        );
        until(|| c.publication.current().published_device(&one).is_some()).await;
        let list = terminal.handle_line("list").await.unwrap().unwrap();
        assert!(
            list.contains("group-1 (native group): not published (confirmed empty relation)."),
            "{list}"
        );

        // A fresh restart restores the withdrawn relation, the published member
        // with unknown state and the reserved group identity.
        let restored = c.reopen_adapter().0;
        {
            let live = restored.context.directory.borrow();
            assert!(
                live.devices
                    .get("group-1")
                    .is_none_or(|slot| slot.work.is_none()),
                "a withdrawn group is not admitted"
            );
            assert!(
                live.devices
                    .get("one")
                    .is_some_and(|slot| slot.work.is_some()),
                "the former hidden member is restored"
            );
        }
        let member = restored.context.physical(&one).unwrap();
        assert_eq!(
            member.functions()[0].snapshot().power(),
            Some(Power::Unknown)
        );
        let opened = crate::app::App::open(
            crate::xiaomi::adapter::SourceHandle(restored.context.clone()),
            store.clone(),
        );
        assert!(opened.plan().unwrap().is_none());
        assert_eq!(opened.current().configuration.root_version, root_after);
        assert!(opened.current().published_device(&group).is_none());
        let recovered = store.devices().load_configuration().unwrap();
        let reserved = recovered
            .devices
            .iter()
            .find(|record| record.key == group)
            .unwrap();
        assert!(reserved.native.is_none());
        assert_eq!(reserved.unique_id, group_before.unique_id);
        assert_eq!(reserved.endpoint, group_before.endpoint);
        assert_eq!(
            reserved.configuration_version,
            group_before.configuration_version + 1
        );
        for member in [&one, &two] {
            let original = before.device(member).unwrap();
            let restored = recovered.device(member).unwrap();
            assert_eq!(restored.unique_id, original.unique_id);
            assert_eq!(restored.endpoint, original.endpoint);
            assert!(opened.current().published_device(member).is_some());
        }
        let status = crate::terminal::AuthStatus::new(
            crate::xiaomi::auth::AuthReport::for_test(
                crate::xiaomi::auth::AuthenticationState::NotSignedIn,
                None,
                crate::xiaomi::auth::CertificateUpdate::NotNeeded,
                0,
            ),
            "/bin/migate".into(),
            "/data".into(),
        );
        let terminal = crate::terminal::bridge::Context::committed(Rc::new(opened), &status);
        let list = terminal.handle_line("list").await.unwrap().unwrap();
        assert!(
            list.contains("group-1 (native group): not published (confirmed empty relation)."),
            "{list}"
        );

        c.cloud.lock().unwrap().catalog_groups.clear();
        c.context.request_sync();
        until(|| {
            store
                .devices()
                .load_configuration()
                .unwrap()
                .groups
                .is_empty()
        })
        .await;
        let deleted = store.devices().load_configuration().unwrap();
        assert!(
            deleted.device(&group).is_none(),
            "a stopped group is still permanently deleted when its record disappears"
        );
        assert!(!deleted.admitted(&group));
        assert_eq!(deleted.root_version, root_after);
        assert_eq!(deleted.max_endpoint, saved.max_endpoint);
        assert!(
            c.terminal()
                .handle_line("list")
                .await
                .unwrap()
                .unwrap()
                .lines()
                .all(|line| !line.contains("group-1"))
        );
    }));
}
