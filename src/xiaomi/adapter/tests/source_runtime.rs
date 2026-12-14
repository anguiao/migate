use super::*;
use crate::device::{CommandError, Function, TemperatureInterval};
use crate::storage::tests::database::open_database;
use crate::xiaomi::capability::PropertyBinding;
use diesel::connection::SimpleConnection;

#[test]
fn readmission_commits_its_own_description_after_the_held_batch_is_ready() {
    let rig = Rig::new(true, &["one", "two"]);
    let context = &rig.source.context;
    let app = Rc::new(crate::app::App::open(
        rig.source.source_handle(),
        rig.store.clone(),
    ));
    let key = DeviceKey::new("xiaomi", "one");
    let next_description = |did: &str| {
        let mut raw = context.directory.borrow().devices[did]
            .latest_description
            .as_ref()
            .unwrap()
            .raw
            .clone();
        raw.instance_type = "urn:miot-spec-v2:device:outlet:0000A002:cuco-v3:3".into();
        raw.instance["type"] = json!(raw.instance_type);
        raw.recognize(false).unwrap()
    };
    let one = next_description("one");
    let two = next_description("two");
    let infos = [&one, &two]
        .map(|description| {
            let raw = &description.raw;
            (
                raw.key.id.clone(),
                crate::xiaomi::mijia::CloudDeviceInfo {
                    did: raw.key.id.clone(),
                    model: raw.model.clone(),
                    instance_type: raw.instance_type.clone(),
                    online: true,
                    lan: crate::xiaomi::mijia::LanCredentials::NotIp,
                },
            )
        })
        .into_iter()
        .collect();
    let before = rig.store.devices().load_configuration().unwrap();
    context.remove("one").unwrap();
    let withdrawn = rig.store.devices().load_configuration().unwrap();
    assert!(withdrawn.device(&key).is_none());
    context.directory.borrow_mut().confirm_members(
        &["one".to_owned(), "two".to_owned()].into_iter().collect(),
        infos,
        None,
    );
    context.pending_description("one", "new admission awaiting description".into());
    let detail = block_on(show_device(&app, "one"));
    assert_eq!(detail.device.status, DeviceStatusKind::Pending);
    let pending = context
        .diagnostics()
        .pending
        .into_iter()
        .find(|p| p.did == "one")
        .unwrap();
    assert!(
        pending
            .preparation
            .iter()
            .any(|reason| reason.contains("new admission awaiting description"))
    );
    assert!(
        detail
            .device
            .issues
            .contains(&Issue::Pending(pending.preparation[0].clone()))
    );
    assert_eq!(
        Catalog::new(&app).list(Some("one"), None, false).devices,
        [detail.device]
    );

    // A new admission remains pending while the retained neighbor awaits its description.
    for description in [None, Some(one.clone())] {
        if let Some(description) = description {
            context
                .directory
                .borrow_mut()
                .accept_description("one", description);
        }
        if let Some(plan) = app.plan().unwrap() {
            assert!(!plan.confirmed_admissions.contains(&key));
            assert!(plan.configuration.device(&key).is_none());
            app.apply(app.prepare(plan)).unwrap();
        }
        assert!(context.directory.borrow().devices["one"].work.is_none());
        assert_eq!(rig.store.devices().load_configuration().unwrap(), withdrawn);
    }

    context
        .directory
        .borrow_mut()
        .accept_description("two", two);
    let mut db = open_database(rig.store.path());
    db.batch_execute(
        "CREATE TRIGGER block_admission BEFORE INSERT ON device_admission WHEN NEW.device_id = 'one'
         BEGIN SELECT RAISE(ABORT, 'injected'); END;",
    ).unwrap();
    let plan = app.plan().unwrap().unwrap();
    assert!(plan.confirmed_admissions.contains(&key));
    assert!(app.apply(app.prepare(plan)).is_err());
    assert_eq!(rig.store.devices().load_configuration().unwrap(), withdrawn);
    db.batch_execute("DROP TRIGGER block_admission").unwrap();
    app.apply(app.prepare(app.plan().unwrap().unwrap()))
        .unwrap();
    assert_eq!(
        context.directory.borrow().devices["one"]
            .work
            .as_ref()
            .unwrap()
            .native
            .instance_type(),
        one.raw.instance_type
    );
    let saved = rig.store.devices().load_configuration().unwrap();
    assert!(saved.admitted(&key));
    assert!(saved.device(&key).unwrap().endpoint > before.max_endpoint);
    let detail = block_on(show_device(&app, "one"));
    assert_ne!(detail.device.status, DeviceStatusKind::Pending);
    assert!(!detail.device.issues.iter().any(
        |issue| matches!(issue,Issue::Unavailable(reason) if reason.contains("source retired"))
    ));
    assert_eq!(
        Catalog::new(&app).list(Some("one"), None, false).devices,
        [detail.device]
    );
}

/// A group whose native control description is unchanged must keep its
/// installed runtime when only the served logical description (member-derived
/// capability interval) changes. Rebuilding native subscriptions here is the
/// whole-replace behavior this slice removes.
#[test]
fn logical_only_group_change_reuses_the_native_runtime() {
    let rig = mixed_lamp_rig();
    block_on(rig.run(|c| async move {
        repair_ready(&c).await;
        let group = function(&c.context, "group-1", "light:2");
        assert_eq!(
            group.description().temperature_interval(),
            Some(TemperatureInterval::new(2700, 6500).unwrap())
        );
        let runtime_before = c.context.directory.borrow().devices["group-1"]
            .work
            .clone()
            .expect("the admitted group has an installed native runtime");

        confirm_group_members(&c, &["member-a", "member-b", "member-c"]);
        c.context.stage();
        until(|| {
            function(&c.context, "group-1", "light:2")
                .description()
                .temperature_interval()
                == Some(TemperatureInterval::new(3000, 6400).unwrap())
        })
        .await;

        let runtime_after = c.context.directory.borrow().devices["group-1"]
            .work
            .clone()
            .expect("the group still has an installed native runtime");
        assert!(
            Rc::ptr_eq(&runtime_before, &runtime_after),
            "a logical-only group change must reuse the installed native runtime, not rebuild it"
        );
        assert!(
            !runtime_before.life.is_closed(),
            "the reused native runtime authority must stay open"
        );
    }));
}

/// The same logical-only change over a real physical-group wire: the native
/// runtime and its subscriptions stay, the new sink receives native
/// notifications, and the retired logical instance cannot accept commands.
#[test]
fn logical_only_group_change_keeps_subscriptions_and_projects_to_the_new_sink() {
    let mut rig = Rig::mesh_group_with_spares();
    rig.add_hub_group("group-1");
    block_on(rig.run(|c| async move {
        c.announce();
        let peer = Rc::new(Peer::default());
        for did in ["group-1", "member-a", "member-b", "member-c", "member-d"] {
            for (piid, value) in [(1, json!(true)), (2, json!(50)), (3, json!(3000))] {
                peer.value(did, PropertyBinding { siid: 2, piid }, value);
            }
        }
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                control
                    .context
                    .directory
                    .borrow()
                    .devices
                    .get("group-1")
                    .is_some_and(|slot| slot.work.is_some())
            })
            .await;
            until(|| {
                matches!(
                    control.context.control_path("group-1"),
                    Some(super::super::routing::ControlPath::Local(_))
                )
            })
            .await;
            let runtime = control.context.directory.borrow().devices["group-1"]
                .work
                .clone()
                .expect("the physical group has a native runtime");
            until(|| {
                runtime
                    .bindings()
                    .iter()
                    .all(|binding| runtime.test_local_subscribed_contains(*binding))
            })
            .await;
            assert_eq!(
                control.context.active_notification("group-1"),
                Some(super::super::model::PathKind::Local)
            );

            let old = function(&control.context, "group-1", "light:2");
            assert_eq!(
                old.description().temperature_interval(),
                Some(TemperatureInterval::new(2700, 6500).unwrap())
            );
            let subscribes = peer.count("subscribe", "group-1", 2);
            let writes = peer.count("rpcReq", "group-1", 2);

            confirm_group_members(control, &["member-a", "member-b", "member-c"]);
            control.context.stage();
            until(|| {
                function(&control.context, "group-1", "light:2")
                    .description()
                    .temperature_interval()
                    == Some(TemperatureInterval::new(3000, 6400).unwrap())
            })
            .await;

            let current = control.context.directory.borrow().devices["group-1"]
                .work
                .clone()
                .expect("the native runtime survives a logical replacement");
            assert!(
                Rc::ptr_eq(&runtime, &current),
                "a logical-only group change must reuse the native runtime"
            );
            assert!(!current.life.is_closed());
            assert_eq!(
                peer.count("subscribe", "group-1", 2),
                subscribes,
                "a logical-only group change must not rebuild native subscriptions"
            );

            // The retired logical instance cannot accept a new command or
            // reach the wire after the sink swap.
            assert!(old.execute(Command::On).await.is_err());

            // Native notifications now project into the new logical sink.
            let new = function(&control.context, "group-1", "light:2");
            peer.notify_value(
                "group-1",
                PropertyBinding { siid: 2, piid: 1 },
                json!(false),
                false,
            );
            until(|| new.snapshot().power() == Some(Power::Off)).await;
            assert_eq!(peer.count("rpcReq", "group-1", 2), writes);
            assert_eq!(peer.count("subscribe", "group-1", 2), subscribes);
        })
        .await;
    }));
}

async fn queue_off_and_remove(c: &Control, channel: &Function) {
    let mut queued = Box::pin(channel.execute(Command::Off));
    assert!(poll_once(queued.as_mut()).await.is_none());

    c.cloud.lock().unwrap().members.clear();
    c.context.request_sync();
    until(|| c.context.physical(&channel.function_key().device).is_none()).await;
    assert!(matches!(queued.await, Err(CommandError::Unavailable(_))));
}

fn assert_still_removed(c: &Control, channel: &Function) {
    let key = channel.function_key();
    assert!(c.context.physical(&key.device).is_none());
    assert!(c.context.control_path(&key.device.id).is_none());
    assert_eq!(channel.snapshot().power(), Some(Power::Off));
    let status = c
        .context
        .commands
        .snapshot(&key.device.id, std::iter::once(key.id.clone()));
    assert!(status[0].last.is_none());
    assert!(status[0].inflight.is_none());
}

#[test]
fn removing_an_outlet_cancels_the_queued_command_but_settles_the_cloud_write() {
    for code in [0, -704, -704_042_011, -704_012_904] {
        let rig = Rig::new(true, &["one"]);
        let (release, gate) = flume::bounded(1);
        {
            let mut cloud = rig.cloud.lock().unwrap();
            cloud.online.insert("one".into());
            cloud.raw_values.insert(("one".into(), 2, 1), json!(false));
            cloud.property_code = code;
            cloud.property_gate = Some(gate);
        }
        block_on(rig.run(|c| async move {
            let outlet = function(&c.context, "one", "outlet:2");
            until(|| outlet.snapshot().power() == Some(Power::Off)).await;
            let mut sent = Box::pin(outlet.execute(Command::On));
            assert!(poll_once(sent.as_mut()).await.is_none());
            until(|| c.cloud.lock().unwrap().property_writes.len() == 1).await;

            queue_off_and_remove(&c, &outlet).await;
            assert!(poll_once(sent.as_mut()).await.is_none());
            release.send(()).unwrap();
            let expected = if code == 0 {
                Ok(())
            } else {
                Err(CommandError::Rejected(format!("cloud code {code}")))
            };
            assert_eq!(sent.await.map(|_| ()), expected);
            assert_still_removed(&c, &outlet);
            assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 1);
        }));
    }
}

#[test]
fn removing_a_device_cancels_the_queued_command_but_settles_the_local_write() {
    for relay in [false, true] {
        for code in [0, -704] {
            let (rig, id) = if relay {
                (
                    Rig::profile_light(
                        "zimi.switch.dhkg05",
                        serde_json::from_str(include_str!(
                            "../../../../tests/fixtures/miot/zimi-dhkg05-v1.json"
                        ))
                        .unwrap(),
                    ),
                    "relay:2",
                )
            } else {
                (Rig::new(true, &["one"]), "outlet:2")
            };
            block_on(rig.run(|c| async move {
                c.announce();
                let control = &c;
                let peer = Rc::new(Peer::default());
                if relay {
                    for siid in [2, 3, 4] {
                        peer.value("one", PropertyBinding { siid, piid: 2 }, json!(0));
                    }
                }
                c.peer(peer, |peer| async move {
                    initialized(control, &peer, &["one"]).await;
                    peer.state.borrow_mut().hold_writes = true;
                    let channel = function(&control.context, "one", id);
                    let mut sent = Box::pin(channel.execute(Command::On));
                    assert!(poll_once(sent.as_mut()).await.is_none());
                    until(|| peer.count("rpcReq", "one", 2) == 1).await;

                    queue_off_and_remove(control, &channel).await;
                    assert!(poll_once(sent.as_mut()).await.is_none());
                    peer.release("one", 2, accepted("one", 2, code)).await;
                    let expected = if code == 0 {
                        Ok(())
                    } else {
                        Err(CommandError::Rejected(format!("gateway code {code}")))
                    };
                    assert_eq!(sent.await.map(|_| ()), expected);
                    assert_still_removed(control, &channel);
                    assert_eq!(peer.count("rpcReq", "one", 2), 1);
                })
                .await;
            }));
        }
    }
}
