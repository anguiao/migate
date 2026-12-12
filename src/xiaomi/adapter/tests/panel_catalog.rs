use super::*;
use crate::{configuration::SplitDevice, storage::tests::database::open_database};
use diesel::connection::SimpleConnection;

const PANEL: &str = "urn:miot-spec-v2:device:control-panel:0000A099:xiaomi-86v1:1";
const SWITCH: &str = "urn:miot-spec-v2:device:switch:0000A003:zimi-dhkg05:1:0000C810";

fn panel(did: &str) -> (&str, &'static str, Value) {
    (
        did,
        "xiaomi.controller.86v1",
        serde_json::from_str(include_str!(
            "../../../../tests/fixtures/miot/xiaomi-86v1-v1.json"
        ))
        .unwrap(),
    )
}

fn record(did: &str, name: &str) -> Value {
    json!({
        "did": did, "model": "xiaomi.controller.86v1", "spec_type": PANEL,
        "isOnline": true, "name": name,
    })
}

fn alias(did: &str, parent: &str, siid: u32, name: &str) -> Value {
    let mut record = record(did, name);
    record["extra"] = json!({"split":{"parentId":parent, "moduleId":siid}});
    record
}

fn assert_panel(store: &Store, did: &str) {
    let saved = store.devices().load_configuration().unwrap();
    let device = saved.device(&DeviceKey::new("xiaomi", did)).unwrap();
    let native = device.native.as_ref().unwrap();
    assert_eq!(native.model(), "xiaomi.controller.86v1");
    assert_eq!(native.instance_type(), PANEL);
    assert_eq!(
        device
            .functions
            .iter()
            .map(|f| f.id.as_str())
            .collect::<Vec<_>>(),
        ["relay:10", "relay:11", "relay:12"]
    );
}

fn stored_splits(store: &Store) -> Vec<SplitDevice> {
    store.devices().load_configuration().unwrap().split_devices
}

#[test]
fn untyped_split_with_full_panel_details_publishes_and_controls_only_the_parent() {
    let rig = Rig::new(false, &["panel", "alias", "other"]);
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.members.retain(|did| did != "other");
        for did in ["panel", "alias"] {
            cloud.models.insert(did.into(), "zimi.switch.dhkg05".into());
            cloud.instance_types.insert(did.into(), SWITCH.into());
            cloud.online.insert(did.into());
            for siid in 2..=4 {
                cloud.raw_values.insert((did.into(), siid, 2), json!(0));
            }
        }
        cloud.catalog_instances.insert(
            SWITCH.into(),
            serde_json::from_str(include_str!(
                "../../../../tests/fixtures/miot/zimi-dhkg05-v1.json"
            ))
            .unwrap(),
        );
        cloud.catalog_overrides.insert(
            "alias".into(),
            json!({
                "did":"alias", "model":"zimi.switch.dhkg05", "isOnline":true, "name":"Kitchen",
                "extra":{"split":{"parentId":"panel","moduleId":3}}
            }),
        );
    }
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| c.publication.matter_configuration().entries.len() >= 3).await;
        let current = c.publication.current();
        assert_eq!(current.configuration.split_devices.len(), 1);
        assert_eq!(current.configuration.relay_channels.len(), 3);
        let middle = current
            .configuration
            .relay_channels
            .iter()
            .find(|channel| channel.key.id == "relay:3")
            .unwrap();
        assert_eq!(middle.key.device.id, "panel");
        assert_eq!(middle.label, "Kitchen");
        assert!(
            c.publication
                .matter_configuration()
                .entries
                .iter()
                .all(|entry| entry.device.key().id == "panel")
        );
        assert!(!c.context.directory.borrow().devices.contains_key("alias"));
        function(&c.context, "panel", "relay:3")
            .execute(Command::On)
            .await
            .unwrap();
        {
            let mut cloud = c.cloud.lock().unwrap();
            assert!(
                cloud
                    .detail_requests
                    .iter()
                    .flatten()
                    .all(|did| did != "alias")
            );
            assert!(
                cloud
                    .property_reads
                    .iter()
                    .all(|(did, _, _)| did == "panel")
            );
            assert_eq!(cloud.property_writes.len(), 1);
            let (did, siid, piid, value, _) = &cloud.property_writes[0];
            assert_eq!((did.as_str(), *siid, *piid, *value), ("panel", 3, 1, true));
            let alias = cloud.catalog_overrides.get_mut("alias").unwrap();
            alias["extra"]["split"]["moduleId"] = json!("3");
            alias["name"] = json!("Dining room");
        }
        c.context.request_sync();
        until(|| {
            c.context.diagnostics().catalog_problem.is_some()
                || c.context.directory.borrow().devices.contains_key("alias")
        })
        .await;
        assert!(c.context.diagnostics().catalog_problem.is_some());
        assert!(!c.context.directory.borrow().devices.contains_key("alias"));
        assert_eq!(
            c.store
                .devices()
                .load_configuration()
                .unwrap()
                .split_devices,
            current.configuration.split_devices
        );
        assert_eq!(c.publication.matter_configuration().entries.len(), 3);
        c.cloud
            .lock()
            .unwrap()
            .catalog_overrides
            .get_mut("alias")
            .unwrap()["extra"]["split"]["moduleId"] = json!(3);
        c.clock.advance(Duration::from_secs(3));
        c.context.request_sync();
        until(|| {
            stored_splits(&c.store)
                .iter()
                .any(|split| split.name.as_deref() == Some("Dining room"))
        })
        .await;
        assert!(c.context.diagnostics().catalog_problem.is_none());
        assert_eq!(
            c.store
                .devices()
                .load_configuration()
                .unwrap()
                .relay_channels,
            current.configuration.relay_channels
        );

        c.cloud.lock().unwrap().members = vec!["alias".into(), "other".into()];
        c.context.request_sync();
        let other = DeviceKey::new("xiaomi", "other");
        until(|| c.publication.current().configuration.admitted(&other)).await;
        let saved = c.store.devices().load_configuration().unwrap();
        assert!(saved.split_devices.is_empty());
        assert!(saved.relay_channels.is_empty());
        assert!(!c.context.directory.borrow().devices.contains_key("alias"));
        assert!(
            c.publication
                .matter_configuration()
                .entries
                .iter()
                .all(|entry| entry.device.key() == &other)
        );
        assert!(
            c.cloud
                .lock()
                .unwrap()
                .detail_requests
                .iter()
                .flatten()
                .all(|did| did != "alias")
        );
    }));
}

#[test]
fn complete_catalog_binds_names_and_filters_aliases_before_description_requests() {
    let rig = Rig::catalog(
        false,
        &["panel", "left-alias", "middle-alias", "single", "other"],
        &[
            panel("panel"),
            (
                "single",
                "zimi.switch.dhkg01",
                serde_json::from_str(include_str!(
                    "../../../../tests/fixtures/miot/zimi-dhkg01-v2.json"
                ))
                .unwrap(),
            ),
        ],
    );
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.names.insert("panel".into(), "Panel".into());
        cloud.names.insert("single".into(), "Single key".into());
        cloud.catalog_overrides.insert(
            "left-alias".into(),
            alias("left-alias", "panel", 10, "Left load"),
        );
        cloud.catalog_overrides.insert(
            "middle-alias".into(),
            alias("middle-alias", "panel", 11, "Middle load"),
        );
    }
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| c.publication.current().configuration.relay_channels.len() == 4).await;
        assert_panel(&c.store, "panel");
        let current = c.publication.current();
        let panel_labels = current
            .configuration
            .relay_channels
            .iter()
            .filter(|ch| ch.key.device.id == "panel")
            .map(|ch| (ch.key.id.as_str(), ch.label.as_str()))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(panel_labels["relay:10"], "Left load");
        assert_eq!(panel_labels["relay:11"], "Middle load");
        let channels = stored_splits(&c.store);
        assert_eq!(channels.len(), 2);
        assert!(channels.iter().any(|item| item.did == "left-alias"
            && item.parent_did == "panel"
            && item.siid == 10
            && item.name.as_deref() == Some("Left load")));
        assert!(channels.iter().any(|item| item.did == "middle-alias"
            && item.parent_did == "panel"
            && item.siid == 11
            && item.name.as_deref() == Some("Middle load")));
        assert!(
            c.store
                .devices()
                .load_configuration()
                .unwrap()
                .descriptions
                .iter()
                .any(|item| item.key.id == "single" && item.name.as_deref() == Some("Single key"))
        );
        for did in ["left-alias", "middle-alias"] {
            assert!(!c.context.directory.borrow().devices.contains_key(did));
            assert!(c.context.physical(&DeviceKey::new("xiaomi", did)).is_none());
            assert!(
                !c.cloud
                    .lock()
                    .unwrap()
                    .detail_requests
                    .iter()
                    .flatten()
                    .any(|target| target == did)
            );
        }
        assert!(
            c.context
                .physical(&DeviceKey::new("xiaomi", "other"))
                .is_some()
        );

        // A failed full directory read preserves the last names and existing
        // physical devices, then retries a name-only change with the same URN.
        let reads = c.cloud.lock().unwrap().catalogs;
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.catalog_status = 503;
            cloud.catalog_overrides.get_mut("left-alias").unwrap()["name"] = json!("Renamed load");
        }
        c.context.request_sync();
        until(|| {
            c.cloud.lock().unwrap().catalogs > reads
                && c.context.diagnostics().catalog_problem.is_some()
        })
        .await;
        assert!(
            stored_splits(&c.store)
                .iter()
                .any(|item| item.did == "left-alias" && item.name.as_deref() == Some("Left load"))
        );
        assert!(
            c.context
                .physical(&DeviceKey::new("xiaomi", "other"))
                .is_some()
        );
        c.cloud.lock().unwrap().catalog_status = 200;
        c.clock.advance(Duration::from_secs(3));
        c.context.request_sync();
        until(|| {
            stored_splits(&c.store).iter().any(|item| {
                item.did == "left-alias" && item.name.as_deref() == Some("Renamed load")
            })
        })
        .await;

        let confirmed = stored_splits(&c.store);
        c.cloud
            .lock()
            .unwrap()
            .catalog_overrides
            .get_mut("left-alias")
            .unwrap()["extra"]["split"]["parentId"] = json!("single");
        c.context.request_sync();
        until(|| {
            c.context.diagnostics().catalog_problem.is_some()
                || stored_splits(&c.store) != confirmed
        })
        .await;
        assert_eq!(
            stored_splits(&c.store),
            confirmed,
            "an inconsistent parent cannot replace the confirmed panel"
        );
    }));
}

#[test]
fn cached_alias_never_restores_as_a_physical_device_even_when_catalog_is_offline() {
    let mut rig = Rig::catalog(true, &["panel", "left-alias", "other"], &[panel("panel")]);
    assert_panel(&rig.store, "panel");
    let mut db = open_database(rig.store.path());
    db.batch_execute(
        "UPDATE home_configuration SET settings_json = json_insert(settings_json, '$.split_devices[#]',
             json_object('did', 'left-alias', 'parent_did', 'panel', 'siid', 10, 'name', 'Left load'))",
    )
    .unwrap();
    drop(db);
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.catalog_status = 503;
        cloud.catalog_overrides.insert(
            "left-alias".into(),
            alias("left-alias", "panel", 10, "Left load"),
        );
    }
    let (source, ready) = rig.reopen_adapter();
    assert!(
        source
            .context
            .physical(&DeviceKey::new("xiaomi", "panel"))
            .is_some()
    );
    assert!(
        source
            .context
            .physical(&DeviceKey::new("xiaomi", "other"))
            .is_some()
    );
    assert!(
        source
            .context
            .physical(&DeviceKey::new("xiaomi", "left-alias"))
            .is_none()
    );
    assert!(
        !source
            .context
            .directory
            .borrow()
            .devices
            .contains_key("left-alias")
    );
    rig.source = source;
    rig.ready = ready;
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| {
            c.cloud.lock().unwrap().catalogs > 0
                && c.context.directory.borrow().devices["panel"].confirmed
        })
        .await;
        assert!(
            !c.context
                .directory
                .borrow()
                .devices
                .contains_key("left-alias")
        );
        assert!(
            c.context
                .physical(&DeviceKey::new("xiaomi", "other"))
                .is_some()
        );
        assert!(
            c.cloud
                .lock()
                .unwrap()
                .detail_requests
                .iter()
                .flatten()
                .all(|did| did != "left-alias")
        );
        c.cloud.lock().unwrap().catalog_status = 200;
        c.clock.advance(Duration::from_secs(3));
        c.context.request_sync();
        until(|| c.context.diagnostics().catalog_problem.is_none()).await;
        let saved = c.store.devices().load_configuration().unwrap();
        let key = DeviceKey::new("xiaomi", "left-alias");
        assert!(saved.device(&key).is_none());
        assert!(!saved.admitted(&key));
        assert!(saved.is_split_alias(&key));
    }));
}

#[test]
fn complete_membership_commits_split_withdrawals_before_device_information() {
    for remove_panel in [false, true] {
        let mut rig = Rig::catalog(
            true,
            &["panel", "left-alias", "right-alias", "other", "other-alias"],
            &[panel("panel"), panel("other")],
        );
        let mut saved = rig.store.devices().load_configuration().unwrap();
        let panels = ["panel", "other"].map(|did| {
            crate::xiaomi::capability::tests::source::SourceFixture::committed(&saved, did)
        });
        saved = crate::configuration::tests::support::next(
            &saved,
            saved.scope.clone().unwrap(),
            panels.into(),
        )
        .configuration;
        assert_eq!(saved.relay_channels.len(), 6);
        for channel in &mut saved.relay_channels {
            channel.mode = Some(crate::device::RelayMode::Wired);
        }
        saved.split_devices = [
            ("left-alias", "panel", 10, "Left"),
            ("other-alias", "other", 10, "Other"),
            ("right-alias", "panel", 11, "Right"),
        ]
        .into_iter()
        .map(|(did, parent, siid, name)| SplitDevice {
            did: did.into(),
            parent_did: parent.into(),
            siid,
            name: Some(name.into()),
        })
        .collect();
        let saved = crate::storage::tests::fixtures::save(&rig.store, &saved);
        {
            let mut cloud = rig.cloud.lock().unwrap();
            for split in &saved.split_devices {
                cloud.catalog_overrides.insert(
                    split.did.clone(),
                    alias(
                        &split.did,
                        &split.parent_did,
                        split.siid,
                        split.name.as_deref().unwrap(),
                    ),
                );
            }
        }
        (rig.source, rig.ready) = rig.reopen_adapter();
        block_on(rig.run_result_without_publication(|c| async move {
            until(|| c.context.directory.borrow().scope_valid()).await;
            c.context.directory.borrow_mut().devices.get_mut("other").unwrap()
                .latest_description.as_mut().unwrap().raw.name = Some("Earlier candidate".into());
            let stale = c.publication.plan().unwrap().unwrap();
            assert_eq!(stale.configuration.split_devices, saved.split_devices);
            let (release, gate) = flume::bounded(1);
            let infos = {
                let mut cloud = c.cloud.lock().unwrap();
                cloud.members.retain(|did| did != "right-alias" && (!remove_panel || did != "panel"));
                if remove_panel { cloud.catalog_status = 503; }
                cloud.info_status = 503;
                cloud.info_gate = Some(gate);
                cloud.infos
            };
            c.context.request_sync();
            until(|| c.cloud.lock().unwrap().infos > infos).await;
            assert_panel(&c.store,"other");
            if !remove_panel {assert_panel(&c.store, "panel");}
            let stored = c.store.devices().load_configuration().unwrap();
            let panel = DeviceKey::new("xiaomi", "panel");
            assert_eq!(stored.device(&panel).is_none(), remove_panel);
            let remaining: Vec<_> = stored.split_devices.iter().map(|split| split.did.as_str()).collect();
            if remove_panel {
                assert_eq!(remaining, ["other-alias"]);
            } else {
                assert_eq!(remaining, ["left-alias", "other-alias"]);
            }
            assert_eq!(stored.root_version, saved.root_version + u32::from(remove_panel));
            assert_eq!(c.context.directory.borrow().split_devices(), stored.split_devices);
            assert_eq!(*c.publication.current().configuration, stored);
            assert!(c.publication.apply(c.publication.prepare(stale)).is_err());
            assert_eq!(c.store.devices().load_configuration().unwrap(), stored);
            release.send(()).unwrap();
            until(|| c.context.diagnostics().catalog_problem.as_deref().is_some_and(|problem| problem.contains("503"))).await;

            let baseline = c.publication.current();
            let mut db = open_database(c.store.path());
            db.batch_execute(
                "CREATE TRIGGER reject_split_update BEFORE UPDATE OF settings_json ON home_configuration
                 WHEN json_extract(OLD.settings_json, '$.split_devices') != json_extract(NEW.settings_json, '$.split_devices')
                 BEGIN SELECT RAISE(ABORT, 'unexpected directory change'); END;",
            ).unwrap();
            let infos = {
                let mut cloud = c.cloud.lock().unwrap();
                cloud.info_gate = None;
                cloud.infos
            };
            c.clock.advance(Duration::from_secs(3));
            c.context.request_sync();
            until(|| c.cloud.lock().unwrap().infos > infos).await;
            assert!(Rc::ptr_eq(&c.publication.current(), &baseline));
            assert_eq!(c.store.devices().load_configuration().unwrap(), stored);
        })).unwrap();
    }
}

#[test]
fn another_home_cannot_contribute_panel_names_or_turn_an_alias_into_a_device() {
    let rig = Rig::catalog(
        false,
        &[
            "panel",
            "foreign-alias",
            "own-alias",
            "unmatched-alias",
            "other",
        ],
        &[panel("panel")],
    );
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.catalog_overrides.insert(
            "own-alias".into(),
            alias("own-alias", "panel", 10, "Own load"),
        );
        cloud.extra_home = Some(vec!["foreign-panel".into(), "outside-alias".into()]);
        let mut foreign_alias = alias("foreign-alias", "foreign-panel", 10, "Foreign load");
        foreign_alias.as_object_mut().unwrap().remove("spec_type");
        cloud
            .catalog_overrides
            .insert("foreign-alias".into(), foreign_alias);
        cloud.catalog_overrides.insert(
            "unmatched-alias".into(),
            alias("unmatched-alias", "absent", 11, "Unmatched load"),
        );
        cloud
            .catalog_groups
            .push(record("foreign-panel", "Foreign panel"));
        cloud
            .catalog_groups
            .push(alias("outside-alias", "panel", 11, "Outside load"));
    }
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| c.publication.current().configuration.relay_channels.len() == 3).await;
        assert_panel(&c.store, "panel");
        let channels = stored_splits(&c.store);
        assert_eq!(
            channels
                .iter()
                .map(|item| item.did.as_str())
                .collect::<Vec<_>>(),
            ["own-alias"]
        );
        for did in [
            "own-alias",
            "foreign-alias",
            "outside-alias",
            "unmatched-alias",
            "foreign-panel",
        ] {
            assert!(!c.context.directory.borrow().devices.contains_key(did));
        }
        assert!(
            c.cloud
                .lock()
                .unwrap()
                .detail_requests
                .iter()
                .flatten()
                .all(|did| !did.contains("alias"))
        );
    }));
}

#[test]
fn failed_first_catalog_defers_unknown_devices_until_the_retry_classifies_them() {
    let rig = Rig::catalog(false, &["panel", "left-alias", "other"], &[panel("panel")]);
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.catalog_status = 503;
        cloud.catalog_overrides.insert(
            "left-alias".into(),
            alias("left-alias", "panel", 10, "Left load"),
        );
    }
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| c.context.directory.borrow().scope.is_some()).await;
        assert!(c.context.directory.borrow().devices.is_empty());
        assert!(c.cloud.lock().unwrap().detail_requests.is_empty());
        assert!(c.context.diagnostics().catalog_problem.is_some());
        c.cloud.lock().unwrap().catalog_status = 200;
        c.clock.advance(Duration::from_secs(3));
        c.context.request_sync();
        until(|| c.publication.current().configuration.relay_channels.len() == 3).await;
        assert_panel(&c.store, "panel");
        assert!(
            !c.context
                .directory
                .borrow()
                .devices
                .contains_key("left-alias")
        );
        assert!(
            c.context
                .physical(&DeviceKey::new("xiaomi", "other"))
                .is_some()
        );
    }));
}
