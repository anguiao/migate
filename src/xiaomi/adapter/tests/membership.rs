use super::*;

#[test]
fn invalid_or_missing_local_capabilities_only_restrict_the_applicable_paths() {
    for missing_push in [false, true] {
        let rig = Rig::new(false, &["one", "multi"]);
        {
            let mut cloud = rig.cloud.lock().unwrap();
            cloud.online.insert("multi".into());
            cloud.names.insert("multi".into(), "Cloud strip".into());
        }
        block_on(rig.run(|c| async move {
            c.announce();
            let peer = Rc::new(Peer::default());
            {
                let mut state = peer.state.borrow_mut();
                state
                    .names
                    .insert("multi".into(), "Stale local name".into());
                if missing_push {
                    state.pushless.insert("multi".into());
                } else {
                    state.bad.insert("multi".into());
                }
            }
            let control = &c;
            c.peer(peer, |peer| async move {
                initialized(control, &peer, &["one"]).await;
                until(|| control.context.cloud_candidate("multi", true).is_ok()).await;
                let strip = control
                    .context
                    .physical(&DeviceKey::new("xiaomi", "multi"))
                    .unwrap();
                assert_eq!(strip.functions().len(), 3);
                assert_eq!(strip.description().label(), "Cloud strip");
                assert_eq!(
                    control.context.local_candidate("multi", false).is_ok(),
                    missing_push
                );
                assert!(control.context.local_candidate("multi", true).is_err());
                function(&control.context, "multi", "outlet:9")
                    .execute(Command::On)
                    .await
                    .unwrap();
                let writes = control.cloud.lock().unwrap().property_writes.clone();
                if missing_push {
                    assert!(writes.is_empty());
                    assert_eq!(peer.count("rpcReq", "multi", 9), 1);
                } else {
                    assert_eq!(writes.len(), 1);
                    assert_eq!(
                        (&*writes[0].0, writes[0].1, writes[0].2, writes[0].3),
                        ("multi", 9, 1, true)
                    );
                    assert_eq!(peer.count("rpcReq", "multi", 0), 0);
                }
                assert_eq!(peer.count("subscribe", "multi", 0), 0);
                {
                    let mut state = peer.state.borrow_mut();
                    state.bad.clear();
                    state.pushless.clear();
                }
                peer.list_changed(&["multi"]);
                initialized(control, &peer, &["one", "multi"]).await;
                function(&control.context, "multi", "outlet:9")
                    .execute(Command::Off)
                    .await
                    .unwrap();
                assert_eq!(
                    peer.count("rpcReq", "multi", 9),
                    1 + usize::from(missing_push)
                );
                assert_eq!(
                    control.cloud.lock().unwrap().property_writes.len(),
                    writes.len()
                );
                assert_eq!(strip.description().label(), "Cloud strip");
            })
            .await;
        }));
    }
}

#[test]
fn stale_local_metadata_does_not_block_local_control_after_cloud_admission() {
    let rig = Rig::new(false, &["multi"]);
    rig.cloud.lock().unwrap().online.insert("multi".into());
    block_on(rig.run(|c| async move {
        c.announce();
        let control = &c;
        let peer = Rc::new(Peer::default());
        peer.state
            .borrow_mut()
            .models
            .insert("multi".into(), "stale.local.model".into());
        c.peer(peer, |peer| async move {
            until(|| {
                peer.lists() > 0
                    && control.context.cloud_candidate("multi", true).is_ok()
                    && control.context.hub.borrow().access("multi").is_some()
            })
            .await;
            // Directory metadata disagreement is not an access qualification.
            assert!(control.context.local_candidate("multi", false).is_ok());
            let usb = function(&control.context, "multi", "outlet:9");
            usb.execute(Command::On).await.unwrap();
            assert_eq!(peer.count("rpcReq", "multi", 9), 1);
            assert!(control.cloud.lock().unwrap().property_writes.is_empty());
            usb.execute(Command::Off).await.unwrap();
            assert_eq!(peer.count("rpcReq", "multi", 9), 2);
            assert!(control.context.cloud_candidate("multi", true).is_ok());
        })
        .await;
    }));
}

#[test]
fn supported_descriptions_and_selected_home_membership_remain_required() {
    let rig = Rig::new(false, &["one", "multi"]);
    rig.cloud.lock().unwrap().unsupported.insert("multi".into());
    block_on(rig.run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(Rc::new(Peer::default()), |peer| async move {
            initialized(control, &peer, &["one"]).await;
            until(|| {
                control
                    .store
                    .devices()
                    .load_configuration()
                    .unwrap()
                    .descriptions
                    .iter()
                    .any(|raw| raw.key.id == "multi" && raw.diagnostic.is_some())
            })
            .await;
            control.context.reconcile("multi").unwrap();
            assert!(
                control
                    .store
                    .devices()
                    .load_configuration()
                    .unwrap()
                    .descriptions
                    .iter()
                    .any(|raw| {
                        raw.key.id == "multi"
                            && raw.diagnostic.as_deref().unwrap().contains("missing")
                    })
            );
            assert_eq!(control.context.physical_devices().len(), 1);
            for did in ["multi", "two"] {
                assert!(
                    control
                        .store
                        .devices()
                        .load_configuration()
                        .unwrap()
                        .device(&DeviceKey::new("xiaomi", did))
                        .cloned()
                        .is_none()
                );
            }
            let urn = "urn:miot-spec-v2:device:outlet:0000A002:cuco-cp7pd:2";
            let mut instance: Value = serde_json::from_str(include_str!(
                "../../../../tests/fixtures/miot/cuco-cp7pd.json"
            ))
            .unwrap();
            instance["type"] = json!(urn);
            {
                let mut cloud = control.cloud.lock().unwrap();
                cloud.unsupported.clear();
                cloud.instance_types.insert("multi".into(), urn.into());
                cloud.catalog_instances.insert(urn.into(), instance);
            }
            control.context.request_sync();
            peer.list_changed(&["multi"]);
            initialized(control, &peer, &["one", "multi"]).await;
            assert!(
                control
                    .context
                    .physical(&DeviceKey::new("xiaomi", "two"))
                    .is_none()
            );
        })
        .await;
    }));
}

#[test]
fn cloud_members_wait_for_local_discovery_to_select_the_first_home() {
    let rig = Rig::new(false, &["one"]);
    rig.cloud.lock().unwrap().online.insert("one".into());
    block_on(rig.run(|c| async move {
        until(|| c.context.diagnostics().catalog_problem.is_some()).await;
        assert!(c.context.directory.borrow().scope.is_none());
        assert!(c.context.physical_devices().is_empty());
        assert_eq!(c.cloud.lock().unwrap().details, 0);
        c.announce();
        until(|| {
            c.context
                .physical(&DeviceKey::new("xiaomi", "one"))
                .is_some()
        })
        .await;
        assert_eq!(
            c.context.directory.borrow().scope.as_ref().unwrap().home_id,
            "local"
        );
    }));
}

#[test]
fn five_minute_member_sync_preserves_normal_periodic_channel_reads() {
    block_on(Rig::new(true, &["one", "multi"]).run(|c| async move {
        c.announce();
        let peer = Rc::new(Peer::default());
        let control = &c;
        c.peer(peer, |peer| async move {
            initialized(control, &peer, &["one", "multi"]).await;
            until(|| {
                control
                    .context
                    .directory
                    .borrow()
                    .devices
                    .values()
                    .all(|slot| slot.loading.is_none())
                    && control
                        .clock
                        .deadlines
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|deadline| *deadline >= Duration::from_secs(300))
            })
            .await;
            let reads = peer
                .state
                .borrow()
                .seen
                .iter()
                .filter(|(op, _)| op == "get")
                .count();
            let homes = control.cloud.lock().unwrap().homes;
            let lists = peer
                .state
                .borrow()
                .seen
                .iter()
                .filter(|(op, _)| op == "getDevList")
                .count();
            control
                .clock
                .automatic
                .store(false, std::sync::atomic::Ordering::Relaxed);
            let next_sync = control.clock.now() + Duration::from_secs(300);
            control.clock.advance(Duration::from_secs(300));
            until(|| {
                control.cloud.lock().unwrap().homes > homes
                    && control
                        .clock
                        .deadlines
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|deadline| *deadline > next_sync)
            })
            .await;
            control.clock.advance(Duration::from_secs(3));
            peer.value(
                "one",
                crate::xiaomi::capability::PropertyBinding { siid: 2, piid: 1 },
                json!(true),
            );
            peer.notify("one", 2, true);
            until(|| {
                function(&control.context, "one", "outlet:2")
                    .snapshot()
                    .power()
                    == Some(Power::On)
            })
            .await;
            control
                .clock
                .automatic
                .store(true, std::sync::atomic::Ordering::Relaxed);
            until(|| {
                peer.state
                    .borrow()
                    .seen
                    .iter()
                    .filter(|(op, _)| op == "get")
                    .count()
                    > reads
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
            run_read_rounds_until(&control.clock, || {
                let state = work.refresh.borrow().snapshot();
                state.pending.is_empty() && state.inflight.is_empty()
            })
            .await;
            let channel_reads = peer.count("get", "one", 2);
            peer.value("one", work.binding("outlet:2"), json!(false));
            control.clock.advance(Duration::from_secs(60));
            run_read_rounds_until(&control.clock, || {
                peer.count("get", "one", 2) > channel_reads
                    && function(&control.context, "one", "outlet:2")
                        .snapshot()
                        .power()
                        == Some(Power::Off)
            })
            .await;
            assert_eq!(peer.lists(), lists);
        })
        .await;
    }));
}

#[test]
fn an_empty_bridge_assigns_a_new_identity_and_name_after_confirmed_removal() {
    block_on(Rig::new(false, &[]).run(|mut c| async move {
        c.ready.take().unwrap().wait().await.unwrap();
        let context = c.context.clone();
        assert!(context.physical_devices().is_empty());
        c.announce();
        let peer = Rc::new(Peer::default());
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| control.context.directory.borrow().scope_valid() && peer.lists() > 0).await;
            control.cloud.lock().unwrap().members = vec!["multi".into()];
            peer.list_changed(&["multi"]);
            initialized(control, &peer, &["multi"]).await;
            let key = DeviceKey::new("xiaomi", "multi");
            control.publication.rename(&key, "Kitchen saved").unwrap();
            let before = control.store.devices().load_configuration().unwrap();
            let identity = before.device(&key).unwrap();
            let old = function(&context, "multi", "outlet:3");
            let gateway = context.local_candidate("multi", false).unwrap();
            control.cloud.lock().unwrap().members.clear();
            peer.list_changed(&["multi"]);
            until(|| {
                context.physical_devices().is_empty() && peer.state.borrow().unsubscribes.len() == 4
            })
            .await;
            assert!(
                control
                    .store
                    .devices()
                    .load_configuration()
                    .unwrap()
                    .device(&key)
                    .is_none(),
                "confirmed removal must release the device identity"
            );
            assert_eq!(
                old.execute(Command::On).await,
                Err(crate::device::CommandError::Cancelled)
            );
            // The old unsubscribe acknowledgments precede this reply on the gateway connection.
            gateway.get_devices(|_| {}).await.result.unwrap();
            peer.notify("multi", 3, true);
            {
                let mut cloud = control.cloud.lock().unwrap();
                cloud.members = vec!["multi".into()];
                cloud
                    .names
                    .insert("multi".into(), "New kitchen strip".into());
            }
            peer.list_changed(&["multi"]);
            initialized(control, &peer, &["multi"]).await;
            let after = control
                .store
                .devices()
                .load_configuration()
                .unwrap()
                .device(&key)
                .cloned()
                .unwrap();
            assert_ne!(after.unique_id, identity.unique_id);
            assert!(after.endpoint > before.max_endpoint);
            assert!(
                after
                    .functions
                    .iter()
                    .all(|function| function.endpoint > before.max_endpoint)
            );
            assert_eq!(after.label, "New kitchen strip");
            assert_eq!(
                function(&context, "multi", "outlet:3").snapshot().power(),
                Some(Power::Off)
            );
        })
        .await;
    }));
}

#[test]
fn complete_membership_removes_devices_even_when_device_information_fails() {
    let rig = Rig::new(true, &["one", "two"]);
    let key = DeviceKey::new("xiaomi", "one");
    let remaining = DeviceKey::new("xiaomi", "two");
    let before = rig.store.devices().load_configuration().unwrap();
    block_on(rig.run(|c| async move {
        until(|| c.context.directory.borrow().scope_valid()).await;
        let one = function(&c.context, "one", "outlet:2");
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.members = vec!["two".into()];
            cloud.info_status = 503;
        }
        c.context.request_sync();
        until(|| {
            c.context
                .diagnostics()
                .catalog_problem
                .as_deref()
                .is_some_and(|p| p.contains("503"))
        })
        .await;
        let saved = c.store.devices().load_configuration().unwrap();
        assert!(
            saved.device(&key).is_none(),
            "the complete home member list already proved removal"
        );
        assert!(saved.descriptions.iter().all(|raw| raw.key != key));
        assert_eq!(saved.device(&remaining), before.device(&remaining));
        assert_eq!(saved.root_version, before.root_version + 1);
        assert!(c.context.physical(&key).is_none());
        assert_eq!(
            one.execute(Command::On).await,
            Err(crate::device::CommandError::Cancelled)
        );
        assert_eq!(*c.publication.current().configuration, saved);
    }));
}

#[test]
fn incomplete_foreign_or_failed_directory_sync_cannot_remove_published_devices() {
    for failure in 0..4 {
        block_on(Rig::new(true, &["one"]).run(|c| async move {
            c.announce();
            let peer = Rc::new(Peer::default());
            let control = &c;
            c.peer(peer, |peer| async move {
                initialized(control, &peer, &["one"]).await;
                {
                    let mut cloud = control.cloud.lock().unwrap();
                    cloud.members.clear();
                    match failure {
                        0 => cloud.partial = true,
                        1 => cloud.foreign = true,
                        2 => cloud.status = 503,
                        _ => cloud.members = vec!["one".into()],
                    };
                }
                if failure == 3 {
                    control.cloud.lock().unwrap().missing_home = true;
                }
                peer.list_changed(&["one"]);
                until(|| control.context.diagnostics().catalog_problem.is_some()).await;
                assert!(
                    control
                        .context
                        .physical(&DeviceKey::new("xiaomi", "one"))
                        .is_some()
                );
                assert!(
                    control
                        .store
                        .devices()
                        .load_configuration()
                        .unwrap()
                        .device(&DeviceKey::new("xiaomi", "one"))
                        .is_some_and(|device| device.native.is_some())
                );
                assert_eq!(
                    function(&control.context, "one", "outlet:2")
                        .snapshot()
                        .availability,
                    Availability::Available
                );
                assert!(peer.state.borrow().unsubscribes.is_empty());
            })
            .await;
        }));
    }
}

#[test]
fn removed_pending_reads_subscriptions_and_commands_cannot_revive_a_device() {
    block_on(Rig::new(true, &["one", "multi"]).run(|c| async move {
        c.announce();
        let peer = Rc::new(Peer::default());
        peer.state.borrow_mut().omit.insert("one".into());
        peer.state
            .borrow_mut()
            .read_timeout
            .insert(("one".into(), 2, 1));
        peer.state
            .borrow_mut()
            .sub_timeout
            .insert(("one".into(), 2, 1));
        let control = &c;
        c.peer(peer, |peer| async move {
            initialized(control, &peer, &["multi"]).await;
            peer.state.borrow_mut().omit.remove("one");
            peer.list_changed(&["one"]);
            until(|| peer.count("get", "one", 2) >= 1 && peer.count("subscribe", "one", 2) >= 1)
                .await;
            // Exercise a legitimate retry before the source is withdrawn.
            until(|| peer.count("subscribe", "one", 2) >= 2).await;
            control
                .clock
                .automatic
                .store(false, std::sync::atomic::Ordering::Relaxed);
            let one = function(&control.context, "one", "outlet:2");
            peer.state.borrow_mut().hold_writes = true;
            let mut command = Box::pin(one.execute(Command::On));
            assert!(poll_once(command.as_mut()).await.is_none());
            until(|| peer.count("rpcReq", "one", 2) == 1).await;
            let retired_reads = peer.count("get", "one", 2);
            let retired_subscriptions = peer.count("subscribe", "one", 2);
            control.cloud.lock().unwrap().members = vec!["multi".into()];
            peer.list_changed(&["one"]);
            until(|| {
                control
                    .context
                    .physical(&DeviceKey::new("xiaomi", "one"))
                    .is_none()
                    && !peer.state.borrow().unsubscribes.is_empty()
            })
            .await;
            assert!(poll_once(command.as_mut()).await.is_none());
            let subs = std::mem::take(&mut peer.state.borrow_mut().held_subs);
            for sub in subs {
                peer.send(Packet::SubAck(SubAck::new(
                    sub.pkid,
                    vec![SubscribeReasonCode::QoS2],
                )));
            }
            peer.release("one", 2, json!({"value":true})).await;
            peer.release("one", 2, accepted("one", 2, 0)).await;
            command.await.unwrap();
            peer.notify("one", 2, true);
            peer.notify("multi", 4, true);
            until(|| {
                function(&control.context, "multi", "outlet:4")
                    .snapshot()
                    .power()
                    == Some(Power::On)
            })
            .await;
            control.clock.advance(Duration::from_secs(10));
            for _ in 0..10 {
                future::yield_now().await;
            }
            assert!(
                control
                    .context
                    .physical(&DeviceKey::new("xiaomi", "one"))
                    .is_none()
            );
            assert_eq!(peer.count("get", "one", 2), retired_reads);
            assert_eq!(peer.count("subscribe", "one", 2), retired_subscriptions);
        })
        .await;
    }));
}

#[test]
fn a_complete_cloud_snapshot_remains_valid_across_a_local_reconnect() {
    let rig = Rig::new(true, &["one", "multi"]);
    let (release, gate) = flume::unbounded();
    block_on(rig.run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(Rc::new(Peer::default()), |peer| async move {
            initialized(control, &peer, &["one", "multi"]).await;
            until(|| control.context.directory.borrow().scope_valid()).await;
            let homes = {
                let mut cloud = control.cloud.lock().unwrap();
                cloud.members = vec!["multi".into()];
                cloud.home_gate = Some(gate);
                cloud.homes
            };
            control.context.request_sync();
            until(|| control.cloud.lock().unwrap().homes > homes).await;
        })
        .await;
        until(|| {
            matches!(
                c.context.diagnostics().gateway,
                GatewayStatus::Unavailable(_)
            )
        })
        .await;
        c.clock.advance(Duration::from_secs(6));
        c.peer(Rc::new(Peer::default()), |peer| async move {
            initialized(control, &peer, &["one", "multi"]).await;
            release.send(()).unwrap();
            until(|| {
                control
                    .context
                    .physical(&DeviceKey::new("xiaomi", "one"))
                    .is_none()
            })
            .await;
            assert!(
                control
                    .context
                    .physical(&DeviceKey::new("xiaomi", "multi"))
                    .is_some()
            );
            function(&control.context, "multi", "outlet:9")
                .execute(Command::On)
                .await
                .unwrap();
        })
        .await;
    }));
}

#[test]
fn pending_cloud_descriptions_retry_on_a_later_event_without_blocking_cached_control() {
    let rig = Rig::new(true, &["one"]);
    rig.cloud.lock().unwrap().members = vec!["one".into(), "multi".into()];
    rig.cloud.lock().unwrap().detail_status = 503;
    block_on(rig.run(|c| async move {
        c.announce();
        let peer = Rc::new(Peer::default());
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                control
                    .context
                    .diagnostics()
                    .pending
                    .iter()
                    .any(|pending| pending.did == "multi" && pending.reason.contains("503"))
            })
            .await;
            initialized(control, &peer, &["one"]).await;
            function(&control.context, "one", "outlet:2")
                .execute(Command::On)
                .await
                .unwrap();
            assert_eq!(control.context.physical_devices().len(), 1);
            assert!(control.cloud.lock().unwrap().details >= 1);
            control.cloud.lock().unwrap().detail_status = 200;
            peer.list_changed(&["multi"]);
            initialized(control, &peer, &["one", "multi"]).await;
            assert!(
                control
                    .context
                    .diagnostics()
                    .pending
                    .iter()
                    .all(|pending| pending.did != "multi")
            );
        })
        .await;
    }));
}
