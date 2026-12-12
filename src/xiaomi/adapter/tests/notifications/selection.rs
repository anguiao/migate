use super::*;
use crate::xiaomi::{
    adapter::model::SubscriptionBinding,
    capability::{EventBinding, PropertyBinding},
};

#[test]
fn cloud_notifications_activate_after_subscription_and_update_cloud_only_device() {
    let rig = Rig::new(true, &["one"]);
    rig.cloud.lock().unwrap().online.insert("one".into());
    let listener = Async::<TcpListener>::bind(([127, 0, 0, 1], 0)).unwrap();
    rig.network
        .notification_address
        .set(Some(listener.get_ref().local_addr().unwrap()));
    block_on(rig.run(|c| async move {
        let mut broker = CloudBroker::accept(&listener).await;
        let mut property = false;
        let mut online = false;
        while !property || !online {
            if let Packet::Subscribe(subscribe) = broker.next().await {
                if subscribe.filters[0].path == "device/one/up/properties_changed/2/1" {
                    assert!(!cloud_active(&c, "one"));
                    property = true;
                }
                online |= subscribe.filters[0].path == "device/one/state/#";
                broker.ack(subscribe).await;
            }
        }
        until(|| {
            cloud_active(&c, "one")
                && function(&c.context, "one", "outlet:2").snapshot().power() == Some(Power::Off)
        })
        .await;
        broker.property("one", 2, true).await;
        until(|| function(&c.context, "one", "outlet:2").snapshot().power() == Some(Power::On))
            .await;
        assert_eq!(
            function(&c.context, "one", "outlet:2")
                .snapshot()
                .availability,
            Availability::Available
        );
    }));
}

#[test]
fn partial_cloud_preparation_after_local_revocation_cannot_activate_old_qos2() {
    let (rig, listener, cloud) = with_cloud_peer(&["multi"]);
    let held = "device/multi/up/properties_changed/9/1";
    cloud.state.borrow_mut().hold.insert(held.into());
    let (start_cloud, local_ready) = flume::bounded(1);
    block_on(rig.run(|c| async move {
        let serve_cloud = async {
            local_ready.recv_async().await.unwrap();
            cloud.run(&listener).await;
        };
        future::or(serve_cloud, async {
            c.announce();
            let control = &c;
            let cloud = &cloud;
            c.peer(Rc::new(Peer::default()), |local| async move {
                initialized(control, &local, &["multi"]).await;
                until(|| local_active(control, "multi")).await;
                control
                    .clock
                    .automatic
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                let paths = [
                    "device/multi/up/properties_changed/2/1",
                    "device/multi/up/properties_changed/3/1",
                    "device/multi/up/properties_changed/4/1",
                    held,
                ];
                let handle = control
                    .context
                    .hub
                    .borrow()
                    .session()
                    .unwrap()
                    .handle
                    .clone();
                local_device_offline(&control.context, &handle, "multi");
                start_cloud.send(()).unwrap();
                until(|| {
                    cloud
                        .state
                        .borrow()
                        .held
                        .iter()
                        .any(|subscribe| subscribe.filters[0].path == held)
                })
                .await;
                until(|| !local_active(control, "multi")).await;
                let outlet = function(&control.context, "multi", "outlet:3");
                cloud.qos2("multi", 3, true, 41);
                until(|| cloud.received(41, false)).await;
                local.notify("multi", 3, true);
                handle.get_devices(|_| {}).await.result.unwrap();
                assert_eq!(outlet.snapshot().power(), Some(Power::Off));
                cloud.state.borrow_mut().hold.remove(held);
                cloud.release(held);
                until(|| cloud_active(control, "multi")).await;
                control
                    .clock
                    .automatic
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                until(|| outlet.snapshot().power() == Some(Power::Off)).await;
                control
                    .clock
                    .automatic
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                cloud.send(Packet::PubRel(PubRel::new(41)));
                until(|| cloud.received(41, true)).await;
                assert_eq!(outlet.snapshot().power(), Some(Power::Off));
                cloud.property("multi", 3, true);
                until(|| outlet.snapshot().power() == Some(Power::On)).await;
                for path in paths {
                    assert_eq!(cloud.count(path), 1, "{path}");
                }
            })
            .await;
        })
        .await;
    }));
}

#[test]
fn local_cloud_local_delivery_epochs_do_not_reactivate_an_old_pubrel() {
    let (rig, listener, cloud) = with_cloud_peer(&["one"]);
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            c.announce();
            let control = &c;
            let cloud = &cloud;
            c.peer(Rc::new(Peer::default()), |local| async move {
                initialized(control, &local, &["one"]).await;
                until(|| local_active(control, "one")).await;
                control.context.hub.borrow_mut().degrade();
                control.context.changed.notify(usize::MAX);
                until(|| cloud_active(control, "one")).await;
                cloud.qos2("one", 2, true, 45);
                until(|| cloud.received(45, false)).await;
                control.context.hub.borrow_mut().restore_priority();
                control.context.changed.notify(usize::MAX);
                until(|| local_active(control, "one")).await;
                local.notify("one", 2, false);
                until(|| {
                    function(&control.context, "one", "outlet:2")
                        .snapshot()
                        .power()
                        == Some(Power::Off)
                })
                .await;
                control.context.hub.borrow_mut().degrade();
                control.context.changed.notify(usize::MAX);
                until(|| cloud_active(control, "one")).await;
                cloud.send(Packet::PubRel(PubRel::new(45)));
                until(|| cloud.received(45, true)).await;
                assert_eq!(
                    function(&control.context, "one", "outlet:2")
                        .snapshot()
                        .power(),
                    Some(Power::Off)
                );
                cloud.property("one", 2, true);
                until(|| {
                    function(&control.context, "one", "outlet:2")
                        .snapshot()
                        .power()
                        == Some(Power::On)
                })
                .await;
            })
            .await;
        })
        .await;
    }));
}

#[test]
fn exhausted_local_preparation_uses_cloud_and_diagnostic_wakes_do_not_restart_it() {
    let (rig, listener, cloud) = with_cloud_peer(&["multi"]);
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            // Establish the shared cloud connection before opening the local
            // retry window; its real attachment change may otherwise reopen it.
            until(|| cloud_active(&c, "multi")).await;
            c.announce();
            let control = &c;
            let cloud = &cloud;
            let local = Rc::new(Peer::default());
            local
                .state
                .borrow_mut()
                .sub_reject
                .insert(("multi".into(), 9, 1));
            c.peer(local, |local| async move {
                until(|| {
                    local.count("subscribe", "multi", 9) == 4 && cloud_active(control, "multi")
                })
                .await;
                control
                    .clock
                    .automatic
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                let count = local.count("subscribe", "multi", 9);
                for _ in 0..20 {
                    control.context.changed.notify(usize::MAX);
                    future::yield_now().await;
                }
                control.clock.advance(Duration::from_millis(10));
                assert!(
                    !control.context.directory.borrow().devices["multi"]
                        .work
                        .as_ref()
                        .unwrap()
                        .notifications_preparing()
                );
                assert_eq!(local.count("subscribe", "multi", 9), count);
                cloud.property("multi", 9, true);
                until(|| {
                    function(&control.context, "multi", "outlet:9")
                        .snapshot()
                        .power()
                        == Some(Power::On)
                })
                .await;
                assert!(
                    control.context.directory.borrow().devices["multi"]
                        .work
                        .as_ref()
                        .unwrap()
                        .test_local_exhausted()
                );
                assert_eq!(local.count("subscribe", "multi", 3), 1);
                // A real information update opens one new bounded preparation window.
                local.state.borrow_mut().sub_reject.clear();
                local.list_changed(&["multi"]);
                let due = control.clock.now() + Duration::from_millis(10);
                until(|| control.clock.deadlines.lock().unwrap().contains(&due)).await;
                control.clock.advance(Duration::from_millis(10));
                until(|| local_active(control, "multi")).await;
                assert_eq!(local.count("subscribe", "multi", 9), count + 1);
            })
            .await;
        })
        .await;
    }));
}

#[test]
fn new_and_restored_pushless_devices_read_and_control_without_local_notifications() {
    for restored in [true, false] {
        block_on(Rig::new(restored, &["one"]).run(|c| async move {
            c.announce();
            let local = Rc::new(Peer::default());
            local.state.borrow_mut().pushless.insert("one".into());
            let control = &c;
            c.peer(local, |local| async move {
                until(|| {
                    control
                        .context
                        .physical(&DeviceKey::new("xiaomi", "one"))
                        .is_some_and(|physical| {
                            physical.functions()[0].snapshot().power() == Some(Power::Off)
                        })
                })
                .await;
                assert_eq!(local.count("get", "one", 2), 1);
                assert_eq!(local.count("subscribe", "one", 2), 0);
                function(&control.context, "one", "outlet:2")
                    .execute(Command::On)
                    .await
                    .unwrap();
                assert_eq!(local.count("rpcReq", "one", 2), 1);
                assert!(control.context.local_candidate("one", true).is_err());
                assert!(
                    !control.context.directory.borrow().devices["one"]
                        .work
                        .as_ref()
                        .is_some_and(|work| work.test_local_attached())
                );
            })
            .await;
        }));
    }
}

#[test]
fn real_source_handoff_and_cloud_read_preserve_inflight_write_rules_and_fifo() {
    for notify_after_send in [false, true] {
        let (rig, listener, cloud) = with_cloud_peer(&["one"]);
        block_on(rig.run(|c| async move {
            future::or(cloud.run(&listener), async {
                c.announce();
                let control = &c;
                let cloud = &cloud;
                c.peer(Rc::new(Peer::default()), |local| async move {
                    initialized(control, &local, &["one"]).await;
                    // Queued commands need the cloud HTTP route as soon as the hub goes offline.
                    until(|| {
                        local_active(control, "one")
                            && control.context.cloud_candidate("one", true).is_ok()
                    })
                    .await;
                    control
                        .clock
                        .automatic
                        .store(false, std::sync::atomic::Ordering::Relaxed);
                    let one = function(&control.context, "one", "outlet:2");
                    local.state.borrow_mut().hold_writes = true;
                    let mut first = Box::pin(one.execute(Command::On));
                    assert!(poll_once(first.as_mut()).await.is_none());
                    until(|| local.count("rpcReq", "one", 2) == 1).await;
                    let mut second = Box::pin(one.execute(Command::Toggle));
                    assert!(poll_once(second.as_mut()).await.is_none());
                    let reads = control.cloud.lock().unwrap().property_reads.len();
                    let handle = control
                        .context
                        .hub
                        .borrow()
                        .session()
                        .unwrap()
                        .handle
                        .clone();
                    local_device_offline(&control.context, &handle, "one");
                    control
                        .clock
                        .automatic
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    until(|| {
                        cloud_active(control, "one")
                            && control.cloud.lock().unwrap().property_reads.len() > reads
                    })
                    .await;
                    control
                        .clock
                        .automatic
                        .store(false, std::sync::atomic::Ordering::Relaxed);
                    let work = control.context.directory.borrow().devices["one"]
                        .work
                        .clone()
                        .unwrap();
                    until(|| work.refresh.borrow().snapshot().inflight.is_empty()).await;
                    assert_eq!(one.snapshot().power(), Some(Power::Off));
                    if notify_after_send {
                        cloud.property("one", 2, true);
                        until(|| one.snapshot().power() == Some(Power::On)).await;
                        cloud.property("one", 2, false);
                        until(|| one.snapshot().power() == Some(Power::Off)).await;
                    }
                    local.release("one", 2, accepted("one", 2, 0)).await;
                    assert_eq!(
                        first.await.unwrap().power(),
                        Some(if notify_after_send {
                            Power::Off
                        } else {
                            Power::On
                        })
                    );
                    assert_eq!(
                        second.await.unwrap().power(),
                        Some(if notify_after_send {
                            Power::On
                        } else {
                            Power::Off
                        })
                    );
                    assert_eq!(local.count("rpcReq", "one", 2), 1);
                    let cloud = control.cloud.lock().unwrap();
                    assert_eq!(cloud.property_writes.len(), 1);
                    assert_eq!(cloud.property_writes[0].3, notify_after_send);
                })
                .await;
            })
            .await;
        }));
    }
}

#[test]
fn losing_cloud_connection_reopens_the_exhausted_local_fallback_window() {
    let (rig, listener, cloud) = with_cloud_peer(&["one"]);
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            let local = Rc::new(Peer::default());
            local
                .state
                .borrow_mut()
                .sub_reject
                .insert(("one".into(), 2, 1));
            c.announce();
            let control = &c;
            let cloud = &cloud;
            c.peer(local, |local| async move {
                until(|| {
                    local.count("subscribe", "one", 2) == 4
                        && cloud_active(control, "one")
                        && control.context.directory.borrow().devices["one"]
                            .work
                            .as_ref()
                            .unwrap()
                            .test_local_exhausted()
                })
                .await;
                assert_eq!(
                    control.context.priority(),
                    super::super::super::routing::PathPriority::LocalFirst
                );
                control
                    .clock
                    .automatic
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                assert_cloud_subscription_fallback(
                    control,
                    "one",
                    "outlet:2",
                    PropertyBinding { siid: 2, piid: 1 },
                )
                .await;
                local.state.borrow_mut().sub_reject.clear();

                cloud.send(Packet::Disconnect(Disconnect::new()));
                until(|| control.context.notifications.borrow().is_none()).await;
                assert!(
                    !control.context.directory.borrow().devices["one"]
                        .work
                        .as_ref()
                        .unwrap()
                        .test_local_exhausted(),
                    "removing the cloud candidate must reopen one local fallback window"
                );
                let due = control.clock.now() + Duration::from_millis(10);
                advance_to(&control.clock, due).await;
                until(|| local_active(control, "one")).await;
                assert_eq!(local.count("subscribe", "one", 2), 5);
                for _ in 0..20 {
                    control.context.changed.notify(usize::MAX);
                    future::yield_now().await;
                }
                control.clock.advance(Duration::from_millis(10));
                assert_eq!(local.count("subscribe", "one", 2), 5);
            })
            .await;
        })
        .await;
    }));
}

#[test]
fn device_timeout_keeps_local_notifications_until_connection_is_lost() {
    let (rig, listener, cloud) = with_cloud_peer(&["one"]);
    rig.network.use_short_gateway_request_timeout();
    let property = "device/one/up/properties_changed/2/1";
    let (release, gate) = flume::bounded(1);
    rig.cloud.lock().unwrap().home_gate = Some(gate);
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            c.announce();
            let control = &c;
            let cloud = &cloud;
            c.peer(Rc::new(Peer::default()), |local| async move {
                initialized(control, &local, &["one"]).await;
                until(|| local_active(control, "one")).await;
                control.cloud.lock().unwrap().home_gate = None;
                release.send(()).unwrap();
                until(|| cloud.count("device/one/state/#") == 1).await;

                cloud_packet_barrier(cloud, 179).await;
                let subscriptions = cloud.count(property);
                local.state.borrow_mut().hold_writes = true;
                let one = function(&control.context, "one", "outlet:2");
                let command = one.execute(Command::On);
                assert_eq!(command.await, Err(crate::device::CommandError::Timeout));
                assert!(local_active(control, "one"));
                assert_eq!(
                    control.context.priority(),
                    super::super::super::routing::PathPriority::LocalFirst
                );
                assert_eq!(local.count("rpcReq", "one", 2), 1);
                assert!(control.cloud.lock().unwrap().property_writes.is_empty());
                control
                    .clock
                    .automatic
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                cloud_packet_barrier(cloud, 184).await;
                assert_eq!(cloud.count(property), subscriptions);
            })
            .await;

            until(|| c.context.hub.borrow().session().is_none()).await;
            assert_eq!(
                c.context.priority(),
                super::super::super::routing::PathPriority::CloudFirst
            );
            until(|| cloud_active(&c, "one")).await;
            let subscriptions = cloud.count(property);
            assert!(subscriptions >= 1);
            for _ in 0..20 {
                c.context.changed.notify(usize::MAX);
                future::yield_now().await;
            }
            cloud_packet_barrier(cloud, 185).await;
            assert_eq!(cloud.count(property), subscriptions);
        })
        .await;
    }));
}

#[test]
fn changed_cloud_online_conditions_reopen_local_windows_but_same_values_do_not() {
    let (rig, listener, cloud) = with_cloud_peer(&["one"]);
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            let local = Rc::new(Peer::default());
            local
                .state
                .borrow_mut()
                .sub_reject
                .insert(("one".into(), 2, 1));
            c.announce();
            let control = &c;
            let cloud = &cloud;
            c.peer(local, |local| async move {
                until(|| {
                    local.count("subscribe", "one", 2) == 4
                        && cloud_active(control, "one")
                        && control.context.directory.borrow().devices["one"]
                            .work
                            .as_ref()
                            .unwrap()
                            .test_local_exhausted()
                })
                .await;
                control
                    .clock
                    .automatic
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                for _ in 0..20 {
                    cloud.online("one", true);
                    control.context.changed.notify(usize::MAX);
                    future::yield_now().await;
                }
                cloud_packet_barrier(cloud, 186).await;
                control.clock.advance(Duration::from_millis(10));
                assert_eq!(local.count("subscribe", "one", 2), 4);
                assert!(
                    control.context.directory.borrow().devices["one"]
                        .work
                        .as_ref()
                        .unwrap()
                        .test_local_exhausted()
                );

                cloud.online("one", false);
                until(|| {
                    !control.context.directory.borrow().devices["one"]
                        .cloud_access
                        .as_ref()
                        .unwrap()
                        .online
                })
                .await;
                assert!(
                    !control.context.directory.borrow().devices["one"]
                        .work
                        .as_ref()
                        .unwrap()
                        .test_local_exhausted(),
                    "a real cloud online change must reopen the still-eligible local source"
                );
                for attempt in 5..=8 {
                    let spacing = if attempt == 5 { 10 } else { 100 };
                    let due = control.clock.now() + Duration::from_millis(spacing);
                    advance_to(&control.clock, due).await;
                    until(|| local.count("subscribe", "one", 2) == attempt).await;
                }
                until(|| {
                    control.context.directory.borrow().devices["one"]
                        .work
                        .as_ref()
                        .unwrap()
                        .test_local_exhausted()
                })
                .await;
                for _ in 0..20 {
                    cloud.online("one", false);
                    control.context.changed.notify(usize::MAX);
                    future::yield_now().await;
                }
                cloud_packet_barrier(cloud, 187).await;
                control.clock.advance(Duration::from_millis(10));
                assert_eq!(local.count("subscribe", "one", 2), 8);
                assert!(
                    control.context.directory.borrow().devices["one"]
                        .work
                        .as_ref()
                        .unwrap()
                        .test_local_exhausted()
                );

                local.state.borrow_mut().sub_reject.clear();
                cloud.online("one", true);
                until(|| {
                    control.context.directory.borrow().devices["one"]
                        .cloud_access
                        .as_ref()
                        .unwrap()
                        .online
                })
                .await;
                assert!(
                    !control.context.directory.borrow().devices["one"]
                        .work
                        .as_ref()
                        .unwrap()
                        .test_local_exhausted()
                );
                let due = control.clock.now() + Duration::from_millis(10);
                advance_to(&control.clock, due).await;
                until(|| local_active(control, "one")).await;
                assert_eq!(local.count("subscribe", "one", 2), 9);
            })
            .await;
        })
        .await;
    }));
}

#[test]
fn property_and_event_subscriptions_remain_ready_on_both_valid_sources() {
    let (rig, listener, cloud) = with_cloud_rig(Rig::profile_light(
        "xiaomi.motion.pir1",
        serde_json::from_str(include_str!(
            "../../../../../tests/fixtures/miot/xiaomi-pir1-v3.json"
        ))
        .unwrap(),
    ));
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            until(|| {
                c.context.directory.borrow().devices["one"]
                    .work
                    .as_ref()
                    .unwrap()
                    .function_observer("motion:2:1024")
                    .is_some_and(|source| source.kind() == PathKind::Cloud)
            })
            .await;
            c.announce();
            let local = Rc::new(Peer::default());
            local.value(
                "one",
                crate::xiaomi::capability::PropertyBinding {
                    siid: 2,
                    piid: 1024,
                },
                json!(300),
            );
            let control = &c;
            let cloud = &cloud;
            c.peer(local, |local| async move {
                let work = control.context.directory.borrow().devices["one"]
                    .work
                    .clone()
                    .unwrap();
                until(|| {
                    work.function_observer("motion:2:1024")
                        .is_some_and(|source| source.kind() == PathKind::Local)
                })
                .await;
                let status = control.context.diagnostics();
                let subscriptions = &status
                    .devices
                    .iter()
                    .find(|device| device.did == "one")
                    .unwrap()
                    .functions
                    .iter()
                    .find(|function| function.function == "motion:2:1024")
                    .unwrap()
                    .subscriptions;
                assert_eq!(subscriptions.len(), 4);
                for source in [PathKind::Local, PathKind::Cloud] {
                    for binding in [
                        SubscriptionBinding::Property(PropertyBinding {
                            siid: 2,
                            piid: 1024,
                        }),
                        SubscriptionBinding::Event(EventBinding {
                            siid: 2,
                            eiid: 1008,
                        }),
                    ] {
                        assert_eq!(
                            subscriptions
                                .iter()
                                .filter(
                                    |status| status.source == source && status.binding == binding
                                )
                                .count(),
                            1
                        );
                    }
                }
                assert!(
                    subscriptions
                        .iter()
                        .all(|status| status.ready && status.problem.is_none()),
                    "{subscriptions:?}"
                );
                let local_count = local.count("subscribe", "one", 2);
                let cloud_path = "device/one/up/event_occured/2/1008";
                let cloud_count = cloud.count(cloud_path);
                control.context.hub.borrow_mut().degrade();
                control.context.changed.notify(usize::MAX);
                until(|| cloud_active(control, "one")).await;
                control.context.hub.borrow_mut().restore_priority();
                control.context.changed.notify(usize::MAX);
                until(|| local_active(control, "one")).await;
                assert_eq!(local.count("subscribe", "one", 2), local_count);
                assert_eq!(cloud.count(cloud_path), cloud_count);
            })
            .await;
        })
        .await;
    }));
}
