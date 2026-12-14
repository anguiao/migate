use super::*;

#[test]
fn an_offline_group_write_rechecks_its_catalog_record_and_leaves_members_alone() {
    let rig = physical_group_rig();
    rig.cloud
        .lock()
        .unwrap()
        .online
        .extend(["one", "two"].map(String::from));
    block_on(rig.run(|c| async move {
        c.announce();
        wait_for_group_pair(&c).await;
        until(|| {
            !c.context.sync_requested.get()
                && ["one", "two"]
                    .iter()
                    .all(|did| c.context.cloud_candidate(did, true).is_ok())
        })
        .await;
        let infos = {
            let mut state = c.cloud.lock().unwrap();
            state.property_code = -704_042_011;
            state.catalog_groups[0]["isOnline"] = json!(false);
            state.infos
        };
        let light = function(&c.context, "group-1", "light:2");
        assert!(matches!(
            light.execute(Command::Off).await,
            Err(crate::device::CommandError::Rejected(_))
        ));
        // A full sync can report the group offline before the targeted check returns.
        until(|| {
            c.cloud.lock().unwrap().infos > infos
                && c.context.directory.borrow().devices["group-1"]
                    .online_check
                    .is_none()
        })
        .await;
        assert_eq!(
            c.context.device_routes("group-1").physical_online,
            Some(false)
        );
        assert_eq!(
            c.cloud.lock().unwrap().last_info_dids,
            json!(["group-record"])
        );
        for member in ["one", "two"] {
            assert!(c.context.cloud_candidate(member, true).is_ok());
        }
    }));
}

fn physical_group_rig() -> Rig {
    Rig::mesh_pair(false).with_group("group-record", "group-1", &["one", "two"], true)
}

#[test]
fn physical_group_write_uses_its_own_did_and_read_owns_state() {
    let rig = physical_group_rig();
    let (release_read, read_gate) = flume::bounded::<()>(2);
    block_on(rig.run(|c| async move {
        c.announce();
        wait_for_group_pair(&c).await;
        let (id, power) = {
            let live = c.context.directory.borrow();
            let record = live.devices["group-1"].work.as_ref().unwrap();
            let cached = record.native.clone();
            let function = cached
                .device()
                .functions()
                .iter()
                .find(|function| function.lighting().is_some())
                .unwrap();
            (function.description().id.clone(), function.power().unwrap())
        };
        let light = function(&c.context, "group-1", &id);
        until(|| light.snapshot().power() == Some(Power::Off)).await;
        let key = ("group-1".to_string(), power.siid, power.piid);
        let reads = || {
            c.cloud
                .lock()
                .unwrap()
                .property_reads
                .iter()
                .filter(|key| key.0 == "group-1" && key.1 == power.siid && key.2 == power.piid)
                .count()
        };
        let before = reads();
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.read_values.insert(key.clone(), true);
            cloud.read_gates.insert(key.clone(), read_gate);
        }
        // A genuine gated HTTP read is already in flight before the write.
        let work = c.context.directory.borrow().devices["group-1"]
            .work
            .clone()
            .unwrap();
        work.request_dirty_read(&id, power);
        until(|| reads() == before + 1).await;
        light.execute(Command::On).await.unwrap();
        // The accepted target must not become own state before a real read.
        assert_eq!(light.snapshot().power(), Some(Power::Off));
        // The follow-up read sees a different actual value than the in-flight one.
        c.cloud
            .lock()
            .unwrap()
            .read_values
            .insert(key.clone(), false);
        release_read.send(()).unwrap();
        until(|| reads() == before + 2).await;
        // A read started before the write receipt cannot confirm its result.
        assert_eq!(light.snapshot().power(), Some(Power::Off));
        release_read.send(()).unwrap();
        until(|| work.refresh.borrow().snapshot().inflight.is_empty()).await;
        assert_eq!(light.snapshot().power(), Some(Power::Off));
        let write = c
            .cloud
            .lock()
            .unwrap()
            .numeric_writes
            .iter()
            .find(|(items, _)| items[0]["did"] == "group-1")
            .cloned()
            .expect("native group write");
        assert_eq!(write.0[0]["siid"].as_u64().unwrap() as u32, power.siid);
        assert_eq!(write.0[0]["piid"].as_u64().unwrap() as u32, power.piid);
        assert_eq!(write.0[0]["value"], json!(true));
        // Exactly one follow-up: no further native read after the pair settles.
        for _ in 0..50 {
            future::yield_now().await;
        }
        assert_eq!(reads(), before + 2);
        // A failing own read keeps the last applied state, never the target.
        // The failure is per-property while the account route stays usable.
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.read_gates.remove(&key);
            cloud.raw_values.insert(key.clone(), json!("invalid"));
        }
        let attempts = reads();
        light.execute(Command::On).await.unwrap();
        until(|| reads() > attempts && !work.refresh.borrow().snapshot().problems.is_empty()).await;
        assert_eq!(light.snapshot().power(), Some(Power::Off));
    }));
}

#[test]
fn physical_group_compound_target_requires_every_property_and_readback_owns_state() {
    let rig = physical_group_rig();
    {
        let mut cloud = rig.cloud.lock().unwrap();
        for (piid, value) in [(1, json!(false)), (2, json!(50)), (3, json!(3000))] {
            cloud.raw_values.insert(("group-1".into(), 2, piid), value);
        }
    }
    block_on(rig.run(|c| async move {
        c.announce();
        wait_for_group_pair(&c).await;
        let (id, power, brightness) = {
            let live = c.context.directory.borrow();
            let record = live.devices["group-1"].work.as_ref().unwrap();
            let cached = record.native.clone();
            let light = cached
                .device()
                .functions()
                .iter()
                .find(|function| function.lighting().is_some())
                .unwrap();
            let bindings = light.lighting().unwrap();
            (
                light.description().id.clone(),
                light.power().unwrap(),
                bindings.brightness().as_ref().unwrap().property(),
            )
        };
        let light = function(&c.context, "group-1", &id);
        until(|| light.snapshot().power() == Some(Power::Off)).await;
        let target =
            || crate::device::LightTarget::brightness(Some(true), 70.0).expect("valid test target");
        // Per-property results: power accepted, brightness rejected. The whole
        // action fails and no optimistic state appears.
        c.cloud.lock().unwrap().property_codes.insert(
            ("group-1".into(), brightness.siid, brightness.piid),
            -704_030_013,
        );
        let action = light.begin_light_action(target(), true).unwrap();
        assert!(action.accepted().await.is_err());
        assert_eq!(light.snapshot().power(), Some(Power::Off));
        {
            let cloud = c.cloud.lock().unwrap();
            let (items, _) = cloud
                .numeric_writes
                .iter()
                .find(|(items, _)| items[0]["did"] == "group-1")
                .expect("native group compound write");
            assert_eq!(items.len(), 2);
            assert!(items.iter().all(|item| item["did"] == "group-1"));
            assert_eq!(items[0]["siid"], power.siid);
            assert_eq!(items[0]["piid"], power.piid);
        }
        // All properties accepted while the readback is held: acceptance is
        // independent of actual fields, which are never optimistic targets.
        let work = c.context.directory.borrow().devices["group-1"]
            .work
            .clone()
            .unwrap();
        until(|| {
            work.refresh.borrow().snapshot().pending.is_empty()
                && work.refresh.borrow().snapshot().inflight.is_empty()
        })
        .await;
        c.cloud.lock().unwrap().property_codes.clear();
        let (release, gate) = flume::bounded::<()>(2);
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud
                .read_gates
                .insert(("group-1".into(), power.siid, power.piid), gate.clone());
            cloud
                .read_gates
                .insert(("group-1".into(), brightness.siid, brightness.piid), gate);
            cloud
                .raw_values
                .insert(("group-1".into(), power.siid, power.piid), json!(true));
        }
        let action = light.begin_light_action(target(), true).unwrap();
        action.accepted().await.unwrap();
        assert_eq!(light.snapshot().power(), Some(Power::Off));
        release.send(()).unwrap();
        release.send(()).unwrap();
        until(|| light.snapshot().power() == Some(Power::On)).await;
    }));
}

#[test]
fn failed_membership_keeps_relation_while_offline_own_source_clears_state() {
    let rig = physical_group_rig();
    {
        let mut cloud = rig.cloud.lock().unwrap();
        for (piid, value) in [(1, json!(true)), (2, json!(50)), (3, json!(3000))] {
            cloud.raw_values.insert(("group-1".into(), 2, piid), value);
        }
    }
    block_on(rig.run(|c| async move {
        c.announce();
        wait_for_group_pair(&c).await;
        let (id, admitted) = {
            let live = c.context.directory.borrow();
            let slot = &live.devices["group-1"];
            (
                slot.work.as_ref().unwrap().native.device().functions()[0]
                    .description()
                    .id
                    .clone(),
                slot.work.clone().unwrap(),
            )
        };
        let light = function(&c.context, "group-1", &id);
        until(|| light.snapshot().power() == Some(Power::On)).await;
        // The record stays present, its own online turns false and the member
        // list becomes invalid: the last confirmed relation is retained.
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.catalog_groups[0]["isOnline"] = json!(false);
            cloud.catalog_groups[0]["extra"] = json!({});
        }
        c.context.request_sync();
        // Wait for the actually applied metadata; a removed slot is reported
        // by the assertions below instead of passing a request counter.
        until(|| {
            c.context
                .directory
                .borrow()
                .devices
                .get("group-1")
                .is_none_or(|slot| {
                    slot.cloud_access
                        .as_ref()
                        .is_some_and(|access| !access.online)
                })
        })
        .await;
        {
            let live = c.context.directory.borrow();
            let slot = live
                .devices
                .get("group-1")
                .expect("retained relation keeps the group slot");
            assert!(live.group("group-1").is_some());
            assert!(
                c.context
                    .directory
                    .borrow()
                    .confirmed_groups()
                    .iter()
                    .any(|group| group.membership.group_did == "group-1"
                        && group.membership.members == ["one", "two"])
            );
            assert!(std::rc::Rc::ptr_eq(slot.work.as_ref().unwrap(), &admitted));
        }
        assert!(c.context.control_path("group-1").is_none());
        assert!(matches!(
            light.snapshot().availability,
            Availability::Unavailable(_)
        ));
        assert_eq!(light.snapshot().power(), Some(Power::Unknown));
        // A later valid own online flag with the same failed membership keeps
        // the relation and refreshes the actual fields.
        c.cloud.lock().unwrap().catalog_groups[0]["isOnline"] = json!(true);
        c.context.request_sync();
        until(|| light.snapshot().power() == Some(Power::On)).await;
        assert_eq!(light.snapshot().availability, Availability::Available);
    }));
}

#[test]
fn adding_a_wifi_light_retires_the_mesh_subscription_and_the_group_stays_virtual() {
    use crate::xiaomi::capability::PropertyBinding;

    let mut rig = Rig::lights(&[
        ("one", "yeelink.light.ml9"),
        ("two", "yeelink.light.ml9"),
        ("ceiling", "xiaomi.light.ceil04"),
    ])
    .with_group("group.main", "group.main", &["one", "two"], true);
    rig.add_hub_group("group.main");
    block_on(rig.run(|c| async move {
        c.announce();
        let peer = Rc::new(Peer::default());
        for did in ["one", "two", "ceiling", "group.main"] {
            for (piid, value) in [
                (1, json!(did == "ceiling")),
                (2, json!(50)),
                (3, json!(3000)),
            ] {
                peer.value(did, PropertyBinding { siid: 2, piid }, value);
            }
        }
        let c = &c;
        c.peer(peer, |peer| async move {
            let key = DeviceKey::new("xiaomi", "group.main");
            initialized(c, &peer, &["group.main", "one", "two", "ceiling"]).await;
            let before = c.store.devices().load_configuration().unwrap();
            let original = before.device(&key).unwrap();
            let subscriptions = peer.count("subscribe", "group.main", 2);
            assert!(subscriptions > 0);
            let light = || function(&c.context, "group.main", "light:2");
            assert_eq!(light().snapshot().power(), Some(Power::Off));

            // The catalog also lists the Mesh pair's internal DID in the home roster.
            {
                let mut cloud = c.cloud.lock().unwrap();
                cloud.members.push("group.mesh".into());
                cloud.catalog_groups[0] = group_record(
                    "group.main",
                    "group.main",
                    &["one", "two", "ceiling", "group.mesh"],
                    false,
                );
            }
            c.context.request_sync();
            until(|| c.context.is_virtual_group("group.main")).await;
            until(|| {
                peer.state
                    .borrow()
                    .unsubscribes
                    .iter()
                    .any(|filter| filter.contains("group.main"))
            })
            .await;
            assert!(
                c.context.directory.borrow().devices["group.main"]
                    .work
                    .as_ref()
                    .unwrap()
                    .observer()
                    .is_none()
            );
            let mixed = light();
            until(|| mixed.snapshot().power() == Some(Power::On)).await;
            assert_eq!(
                c.context.active_notification("group.main"),
                Some(PathKind::Local)
            );
            assert_eq!(
                c.context.graph.borrow().groups["group.main"].members,
                ["ceiling", "one", "two"]
            );
            peer.notify("ceiling", 2, false);
            until(|| mixed.snapshot().power() == Some(Power::Off)).await;

            // Removing the Wi-Fi light keeps both the virtual DID and its internal group.
            c.cloud.lock().unwrap().catalog_groups[0] = group_record(
                "group.main",
                "group.main",
                &["one", "two", "group.mesh"],
                false,
            );
            c.context.request_sync();
            until(|| c.context.graph.borrow().groups["group.main"].members == ["one", "two"]).await;
            assert!(c.context.is_virtual_group("group.main"));
            let pair = light();
            until(|| pair.snapshot().power() == Some(Power::Off)).await;
            let after = c.store.devices().load_configuration().unwrap();
            let edited = after.device(&key).unwrap();
            assert_eq!(edited.unique_id, original.unique_id);
            assert_eq!(edited.endpoint, original.endpoint);
            assert_eq!(peer.count("subscribe", "group.main", 2), subscriptions);

            {
                let mut cloud = c.cloud.lock().unwrap();
                cloud.catalog_groups.clear();
                cloud.members.retain(|did| did != "group.mesh");
            }
            c.context.request_sync();
            until(|| c.context.physical(&key).is_none()).await;
            assert!(matches!(
                pair.snapshot().availability,
                Availability::Unavailable(_)
            ));
            assert_eq!(pair.snapshot().power(), Some(Power::Unknown));
            assert!(pair.execute(Command::On).await.is_err());
        })
        .await;
    }));
}
