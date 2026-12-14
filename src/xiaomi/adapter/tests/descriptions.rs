use super::*;
use crate::storage::tests::database::open_database;
use crate::xiaomi::capability::{PropertyBinding, SourceDiagnostic};
use diesel::connection::SimpleConnection;

const POWER: PropertyBinding = PropertyBinding { siid: 2, piid: 1 };
const BRIGHTNESS: PropertyBinding = PropertyBinding { siid: 2, piid: 2 };
const TEMPERATURE: PropertyBinding = PropertyBinding { siid: 2, piid: 4 };

#[test]
fn catalog_renames_update_stored_source_names_without_refetching_instances() {
    let rig = Rig::light_catalog(
        false,
        &[
            ("one", "xiaomi.light.ceil04"),
            ("other", "xiaomi.light.ceil04"),
        ],
        &["two"],
    )
    .with_group("record", "group", &["one", "other"], false);
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| c.publication.current().configuration.devices.len() == 4).await;
        let mut expected = c.store.devices().load_configuration().unwrap();
        let instance_reads = {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.names.insert("two".into(), "Desk outlet".into());
            cloud.catalog_groups[0]["name"] = json!("Ceiling lights");
            cloud.instance_reads.clone()
        };
        for raw in &mut expected.descriptions {
            match raw.key.id.as_str() {
                "two" => raw.name = Some("Desk outlet".into()),
                "group" => raw.name = Some("Ceiling lights".into()),
                _ => {}
            }
        }
        c.context.request_sync();
        until(|| c.publication.current().configuration.descriptions == expected.descriptions).await;
        assert_eq!(c.store.devices().load_configuration().unwrap(), expected);
        assert_eq!(c.cloud.lock().unwrap().instance_reads, instance_reads);
    }));
}

#[test]
fn unsupported_source_is_cached_reported_and_removed_with_the_catalog() {
    let rig = Rig::with_gateway(&[]);
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| {
            c.store
                .devices()
                .load_configuration()
                .unwrap()
                .descriptions
                .iter()
                .any(|raw| raw.key.id == "gateway" && raw.diagnostic.is_some())
        })
        .await;
        assert!(c.publication.matter_configuration().entries.is_empty());
        assert!(c.context.physical_devices().is_empty());
        let saved = c.store.devices().load_configuration().unwrap();
        let raw = &saved.descriptions[0];
        assert_eq!(raw.model, "lumi.gateway.mgl03");
        assert!(!raw.instance["services"].as_array().unwrap().is_empty());
        assert_eq!(raw.name.as_deref(), Some("Hall gateway"));
        assert_eq!(raw.diagnostic, Some(SourceDiagnostic::UnsupportedDevice));
        let urn = raw.instance_type.clone();
        let reads = c.cloud.lock().unwrap().instance_reads[&urn];
        c.context.request_sync();
        let catalogs = c.cloud.lock().unwrap().catalogs;
        until(|| c.cloud.lock().unwrap().catalogs > catalogs).await;
        assert_eq!(c.cloud.lock().unwrap().instance_reads[&urn], reads);
        let detail = c.show("gateway").await;
        let catalog = Catalog::new(&c.publication);
        let all = catalog.list(None, None, false);
        assert_eq!(all.counts.not_published, 1);
        assert_eq!(all.counts.issues, 0);
        assert!(detail.device.unsupported);
        assert_eq!(detail.device.status, DeviceStatusKind::NotPublished);
        assert!(detail.device.issues.is_empty());
        assert_eq!(all.devices, [detail.device]);
        assert!(catalog.list(None, None, true).devices.is_empty());
        assert_eq!(catalog.device_candidates(None)[0].id, "gateway");
        let bridge = crate::management::bridge::Management::new(
            c.publication.diagnostics().auth,
            c.store.path().parent().unwrap().into(),
            5540,
        );
        bridge.publish(c.publication.clone());
        let status = bridge.status().await;
        assert_eq!(status.counts, Some(all.counts));
        assert!(status.issues.is_empty());
        c.cloud.lock().unwrap().members.clear();
        c.context.request_sync();
        until(|| {
            c.store
                .devices()
                .load_configuration()
                .unwrap()
                .descriptions
                .is_empty()
        })
        .await;
        assert!(
            !c.store
                .devices()
                .load_configuration()
                .unwrap()
                .admitted(&DeviceKey::new("xiaomi", "gateway"))
        );
        c.cloud.lock().unwrap().members.push("gateway".into());
        c.context.request_sync();
        until(|| {
            !c.store
                .devices()
                .load_configuration()
                .unwrap()
                .descriptions
                .is_empty()
        })
        .await;
        let reads_before_restart = c.cloud.lock().unwrap().instance_reads.clone();
        let (restored, _) = c.reopen_adapter();
        assert!(
            restored.context.directory.borrow().devices["gateway"]
                .latest_description
                .as_ref()
                .unwrap()
                .raw
                .diagnostic
                .is_some()
        );
        assert!(restored.context.physical_devices().is_empty());
        assert_eq!(
            restored.context.directory.borrow().devices["gateway"]
                .latest_description
                .as_ref()
                .unwrap()
                .raw
                .name
                .as_deref(),
            Some("Hall gateway")
        );
        let app = crate::app::App::open(restored.source_handle(), c.store.clone());
        assert!(app.plan().unwrap().is_none());
        let catalog = Catalog::new(&app);
        assert_eq!(catalog.list(None, None, false).counts.not_published, 1);
        assert!(catalog.list(None, None, true).devices.is_empty());
        assert!(catalog.lookup("Hall gateway").unwrap().0.unsupported);
        restored.source_handle().pending(
            &raw.key,
            &app.current().configuration,
            "planning failed".into(),
        );
        let issues = Catalog::new(&app).list(None, None, true);
        assert_eq!(issues.counts.pending, 1);
        assert_eq!(issues.counts.issues, 1);
        assert_eq!(
            issues.devices[0].issues,
            [Issue::Pending("planning failed".into())]
        );
        assert_eq!(c.cloud.lock().unwrap().instance_reads, reads_before_restart);
    }));
}

fn device_work(c: &Control, did: &str) -> Rc<super::super::work::DeviceWork> {
    c.context.directory.borrow().devices[did]
        .work
        .as_ref()
        .unwrap()
        .clone()
}

#[test]
fn a_native_replacement_clears_its_previous_subscription_failure() {
    block_on(Rig::light("yeelink.light.strip6").run(|c| async move {
        c.announce();
        let peer = Rc::new(Peer::default());
        peer.value("one", POWER, json!(false));
        peer.value("one", BRIGHTNESS, json!(50));
        peer.value("one", TEMPERATURE, json!(2700));
        peer.state
            .borrow_mut()
            .sub_reject
            .insert(("one".into(), 2, 2));
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                control.context.diagnostics().pending.iter().any(|pending| {
                    pending.did == "one"
                        && pending
                            .communication
                            .iter()
                            .any(|reason| reason.contains("subscribe property 2.2"))
                })
            })
            .await;
            peer.state.borrow_mut().sub_reject.clear();
            let before = device_work(control, "one");
            control.upgrade_strip6();
            until(|| {
                let current = device_work(control, "one");
                !Rc::ptr_eq(&before, &current)
            })
            .await;
            assert!(control.context.diagnostics().pending.iter().all(|pending| {
                pending.did != "one"
                    || !pending
                        .communication
                        .iter()
                        .any(|reason| reason.contains("subscribe property 2.2"))
            }));
            let current = device_work(control, "one");
            until(|| current.test_local_subscribed_len() == current.bindings().len()).await;
        })
        .await;
    }));
}

#[test]
fn adding_color_temperature_keeps_identity_filters_old_reads_and_uses_the_new_instance() {
    let rig = Rig::light("yeelink.light.strip6");
    block_on(rig.run(|c| async move {
        c.publication
            .rename(&DeviceKey::new("xiaomi", "one"), "Controller saved name")
            .unwrap();
        c.announce();
        let peer = Rc::new(Peer::default());
        peer.value("one", POWER, json!(false));
        peer.value("one", BRIGHTNESS, json!(50));
        peer.value("one", TEMPERATURE, json!(2700));
        peer.state
            .borrow_mut()
            .sub_timeout
            .insert(("one".into(), 2, 2));
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| peer.count("get", "one", 2) >= 1 && peer.count("subscribe", "one", 2) >= 1)
                .await;
            let key = DeviceKey::new("xiaomi", "one");
            let before = control
                .store
                .devices()
                .load_configuration()
                .unwrap()
                .device(&key)
                .cloned()
                .unwrap();
            assert_eq!(before.label, "Controller saved name");
            let before_physical = control.context.physical(&key).unwrap();
            // Hold the old brightness read across the new color-temperature binding.
            peer.state.borrow_mut().hold_reads = true;
            device_work(control, "one").refresh_property("light:2", BRIGHTNESS);
            until(|| peer.held_property_index("one", BRIGHTNESS).is_some()).await;
            peer.value("one", BRIGHTNESS, json!(70));
            peer.value("one", TEMPERATURE, json!(6000));
            control.upgrade_strip6();
            until(|| {
                control
                    .context
                    .physical(&key)
                    .is_some_and(|now| !before_physical.same_instance(&now))
            })
            .await;
            let old = std::mem::take(&mut peer.state.borrow_mut().held_subs);
            for sub in old {
                peer.send(Packet::SubAck(SubAck::new(
                    sub.pkid,
                    vec![SubscribeReasonCode::QoS2],
                )));
            }
            peer.state.borrow_mut().hold_reads = false;
            let current = function(&control.context, "one", "light:2");
            device_work(control, "one").refresh();
            until(|| {
                let light = current.snapshot().lighting().unwrap();
                light.temperature_kelvin == Some(6000) && light.brightness_percent == Some(70.0)
            })
            .await;
            peer.release_property("one", BRIGHTNESS, json!({"value":50}))
                .await;
            let target = crate::device::LightTarget::temperature(None, 6200.0).unwrap();
            current
                .begin_light_action(target, false)
                .unwrap()
                .accepted()
                .await
                .unwrap();
            assert_eq!(peer.count("rpcReq", "one", 2), 1);
            assert_eq!(
                current.snapshot().lighting().unwrap().brightness_percent,
                Some(70.0)
            );
            assert_eq!(
                current.snapshot().lighting().unwrap().temperature_kelvin,
                Some(6000)
            );
            let after = control
                .store
                .devices()
                .load_configuration()
                .unwrap()
                .device(&key)
                .cloned()
                .unwrap();
            assert_eq!(after.unique_id, before.unique_id);
            assert_eq!(after.endpoint, before.endpoint);
            assert_eq!(after.label, "Controller saved name");
            assert_eq!(
                after.native.as_ref().unwrap().device().functions()[0]
                    .lighting()
                    .unwrap()
                    .temperature()
                    .unwrap()
                    .range()
                    .max(),
                6500
            );
        })
        .await;
    }));
}

#[test]
fn endpoint_exhaustion_is_pending_and_does_not_stop_cached_devices() {
    let mut rig = Rig::new(true, &["one"]);
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.members = vec!["one".into(), "multi".into()];
        cloud
            .names
            .insert("multi".into(), "Study power strip".into());
    }
    let mut configuration = rig.store.devices().load_configuration().unwrap();
    let historical = super::support::device_with_key(rig.data[0].device(), "history");
    configuration
        .devices
        .push(crate::storage::tests::fixtures::identity(
            &historical.physical_description("History"),
            65533,
        ));
    crate::storage::tests::fixtures::save(&rig.store, &configuration);
    let (source, ready) = rig.reopen_adapter();
    rig.source = source;
    rig.ready = ready;
    block_on(rig.run(|c| async move {
        c.announce();
        let peer = Rc::new(Peer::default());
        let control = &c;
        c.peer(peer, |peer| async move {
            initialized(control, &peer, &["one"]).await;
            until(|| {
                control.context.diagnostics().pending.iter().any(|pending| {
                    pending.did == "multi"
                        && pending
                            .preparation
                            .iter()
                            .any(|reason| reason.contains("exhausted"))
                })
            })
            .await;
            assert_eq!(control.context.physical_devices().len(), 1);
            assert!(
                control.context.directory.borrow().devices["multi"]
                    .work
                    .is_none()
            );
            assert!(
                control
                    .store
                    .devices()
                    .load_configuration()
                    .unwrap()
                    .device(&DeviceKey::new("xiaomi", "multi"))
                    .cloned()
                    .is_none()
            );
            let detail = control.show("multi").await;
            assert_eq!(detail.device.name, "Study power strip");
            assert_eq!(detail.device.status, DeviceStatusKind::Pending);
            assert!(
                detail
                    .device
                    .issues
                    .iter()
                    .any(|i| matches!(i,Issue::Pending(reason) if reason.contains("exhausted")))
            );
            assert_eq!(
                Catalog::new(&control.publication)
                    .list(Some("multi"), None, true)
                    .devices,
                [detail.device]
            );

            function(&control.context, "one", "outlet:2")
                .execute(Command::On)
                .await
                .unwrap();
        })
        .await;
    }));
}

#[test]
fn publication_database_failure_keeps_the_complete_cached_configuration() {
    let rig = Rig::new(true, &["one"]);
    block_on(rig.run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(Rc::new(Peer::default()), |peer| async move {
            initialized(control, &peer, &["one"]).await;
            until(|| {
                control.publication.current().configuration.descriptions[0]
                    .name
                    .is_some()
            })
            .await;
            let before = control.store.devices().load_configuration().unwrap();
            open_database(control.store.path())
                .batch_execute(
                    "CREATE TRIGGER fail_multi BEFORE INSERT ON device_admission
                     BEGIN SELECT RAISE(ABORT, 'publication failed'); END;",
                )
                .unwrap();
            control.cloud.lock().unwrap().members.push("multi".into());
            control.context.request_sync();
            until(|| control.publication.failure().is_some()).await;
            assert_eq!(control.context.physical_devices().len(), 1);
            assert_eq!(
                control.store.devices().load_configuration().unwrap(),
                before
            );
            assert_eq!(*control.publication.current().configuration, before);
            function(&control.context, "one", "outlet:2")
                .execute(Command::On)
                .await
                .unwrap();
        })
        .await;
    }));
}
