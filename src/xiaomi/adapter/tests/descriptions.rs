use super::*;
use crate::device::NumericRange;
use crate::storage::tests::database::open_database;
use crate::xiaomi::capability::PropertyBinding;
use diesel::connection::SimpleConnection;

const POWER: PropertyBinding = PropertyBinding { siid: 2, piid: 1 };
const BRIGHTNESS: PropertyBinding = PropertyBinding { siid: 2, piid: 2 };
const TEMPERATURE: PropertyBinding = PropertyBinding { siid: 2, piid: 3 };

#[test]
fn catalog_renames_update_stored_source_names_without_refetching_instances() {
    let rig = Rig::unrestored_with_member_light(&["one", "two"]);
    {
        let mut cloud = rig.cloud.lock().unwrap();
        let instance = group_instance();
        cloud
            .catalog_instances
            .insert(instance["type"].as_str().unwrap().into(), instance);
        cloud
            .catalog_groups
            .push(group_record("record", "group", &["one"], false));
    }
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| c.publication.current().configuration.devices.len() == 3).await;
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
    let rig = Rig::new(false, &["one"]);
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.unsupported.insert("one".into());
        cloud.names.insert("one".into(), "Future device".into());
    }
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| {
            c.store
                .devices()
                .load_configuration()
                .unwrap()
                .descriptions
                .iter()
                .any(|raw| raw.key.id == "one" && raw.diagnostic.is_some())
        })
        .await;
        assert!(c.publication.matter_configuration().entries.is_empty());
        assert!(c.context.physical_devices().is_empty());
        let saved = c.store.devices().load_configuration().unwrap();
        let raw = &saved.descriptions[0];
        assert_eq!(raw.name.as_deref(), Some("Future device"));
        assert!(
            raw.diagnostic
                .as_deref()
                .unwrap()
                .contains("no supported MIoT functions")
        );
        let urn = raw.instance_type.clone();
        let reads = c.cloud.lock().unwrap().instance_reads[&urn];
        c.context.request_sync();
        let catalogs = c.cloud.lock().unwrap().catalogs;
        until(|| c.cloud.lock().unwrap().catalogs > catalogs).await;
        assert_eq!(c.cloud.lock().unwrap().instance_reads[&urn], reads);
        let terminal = c.terminal();
        let list = terminal.handle_line("list").await.unwrap().unwrap();
        assert!(
            list.contains("one") && list.contains("no supported MIoT functions"),
            "{list}"
        );
        let detail = terminal.handle_line("status one").await.unwrap().unwrap();
        assert!(detail.contains("recognition issue"), "{detail}");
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
                .admitted(&DeviceKey::new("xiaomi", "one"))
        );
        c.cloud.lock().unwrap().members.push("one".into());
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
            restored.context.directory.borrow().devices["one"]
                .latest_description
                .as_ref()
                .unwrap()
                .raw
                .diagnostic
                .is_some()
        );
        assert!(restored.context.physical_devices().is_empty());
        assert_eq!(
            restored.context.directory.borrow().devices["one"]
                .latest_description
                .as_ref()
                .unwrap()
                .raw
                .name
                .as_deref(),
            Some("Future device")
        );
        let app = crate::app::App::open(restored.source_handle(), c.store.clone());
        assert!(app.plan().unwrap().is_none());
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

async fn release_read(peer: &Peer, did: &str, siid: u32, value: Value) {
    let index = peer
        .state
        .borrow()
        .held
        .iter()
        .position(|(publish, _)| {
            let payload = decode_mips(&publish.payload).unwrap().payload;
            publish.topic.rsplit('/').next() == Some("get")
                && payload["did"] == did
                && payload["siid"] == siid
        })
        .unwrap();
    let (publish, _) = peer.state.borrow_mut().held.remove(index);
    let client = peer.state.borrow().client_id.clone();
    peer.send(response(&client, &publish, value));
}

#[test]
fn a_native_replacement_clears_its_previous_subscription_failure() {
    block_on(Rig::light("xiaomi.light.ceil04").run(|c| async move {
        c.announce();
        let peer = Rc::new(Peer::default());
        peer.value("one", POWER, json!(false));
        peer.value("one", BRIGHTNESS, json!(50));
        peer.value("one", TEMPERATURE, json!(2700));
        peer.state
            .borrow_mut()
            .sub_reject
            .insert(("one".into(), 2, 3));
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                control.context.diagnostics().pending.iter().any(|pending| {
                    pending.did == "one" && pending.reason.contains("subscribe property 2.3")
                })
            })
            .await;
            peer.state.borrow_mut().sub_reject.clear();
            let before = device_work(control, "one");
            let mut replacement = before.native.clone();
            replacement = crate::xiaomi::capability::NativeDescription::new(
                replacement.model().to_owned(),
                replacement.instance_type().to_owned(),
                super::support::device_with_temperature_grid(
                    replacement.device(),
                    NumericRange::new(3000, 5500, 1).unwrap(),
                ),
            )
            .unwrap();
            control
                .context
                .directory
                .borrow_mut()
                .devices
                .get_mut("one")
                .unwrap()
                .latest_description
                .as_mut()
                .unwrap()
                .native = Some(replacement);
            control.context.reconcile("one").unwrap();
            until(|| {
                let current = device_work(control, "one");
                !Rc::ptr_eq(&before, &current)
            })
            .await;
            assert!(control.context.diagnostics().pending.iter().all(|pending| {
                pending.did != "one" || !pending.reason.contains("subscribe property 2.3")
            }));
            let current = device_work(control, "one");
            until(|| current.test_local_subscribed_len() == current.bindings().len()).await;
        })
        .await;
    }));
}

#[test]
fn a_supported_range_change_keeps_identity_filters_old_reads_and_uses_the_new_instance() {
    let rig = Rig::light("xiaomi.light.ceil04");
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
            .insert(("one".into(), 2, 3));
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
            // Hold one old-instance temperature read; its late value stays
            // inside the widened range, so only instance filtering can reject it.
            peer.state.borrow_mut().hold_reads = true;
            device_work(control, "one").refresh_property("light:2", TEMPERATURE);
            until(|| !peer.state.borrow().held.is_empty()).await;
            let mut changed = device_work(control, "one").native.clone();
            changed = crate::xiaomi::capability::NativeDescription::new(
                changed.model().to_owned(),
                changed.instance_type().to_owned(),
                super::support::device_with_temperature_grid(
                    changed.device(),
                    NumericRange::new(2700, 6500, 1).unwrap(),
                ),
            )
            .unwrap();
            peer.value("one", TEMPERATURE, json!(6000));
            control
                .context
                .directory
                .borrow_mut()
                .devices
                .get_mut("one")
                .unwrap()
                .latest_description
                .as_mut()
                .unwrap()
                .native = Some(changed);
            control.context.reconcile("one").unwrap();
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
            until(|| current.snapshot().lighting().unwrap().temperature_kelvin == Some(6000)).await;
            // The old held read (2700 K) belongs to the retired instance and
            // must not overwrite the new instance's actual 6000 K.
            release_read(&peer, "one", 2, json!({"value":2700})).await;
            let target = crate::device::LightTarget::temperature(None, 6200.0).unwrap();
            current
                .begin_light_action(target, false)
                .unwrap()
                .accepted()
                .await
                .unwrap();
            assert_eq!(peer.count("rpcReq", "one", 2), 1);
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
                control
                    .context
                    .diagnostics()
                    .pending
                    .iter()
                    .any(|pending| pending.did == "multi" && pending.reason.contains("exhausted"))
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
            let terminal =
                crate::terminal::bridge::Context::committed(control.publication.clone(), &status);
            let list = terminal.handle_line("list").await.unwrap().unwrap();
            let pending = list
                .lines()
                .find(|line| line.starts_with("multi (") && line.contains(": pending ("))
                .unwrap_or_else(|| panic!("missing pending device: {list}"));
            assert!(pending.contains("exhausted"), "{pending}");
            assert!(pending.contains("Study power strip"), "{pending}");
            let detail = terminal.handle_line("status multi").await.unwrap().unwrap();
            assert_eq!(detail, pending);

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
