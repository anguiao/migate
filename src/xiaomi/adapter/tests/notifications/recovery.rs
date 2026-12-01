use super::*;

#[test]
fn mqtt_network_retry_caps_at_six_hundred_seconds_and_new_token_resets_it_immediately() {
    let (rig, listener, peer) = with_cloud_peer(&["one"]);
    let network = rig.network.clone();
    rig.clock
        .automatic
        .store(false, std::sync::atomic::Ordering::Relaxed);
    peer.state
        .borrow_mut()
        .connacks
        .extend(std::iter::repeat_n(ConnectReturnCode::ServerUnavailable, 9));
    block_on(rig.run(|c| async move {
        future::or(peer.run(&listener), async {
            until(|| peer.state.borrow().connects.len() == 1).await;
            for (index, seconds) in [10, 20, 40, 80, 160, 320, 600].into_iter().enumerate() {
                until(|| network.notification_results.get() == index + 1).await;
                let due = c.clock.now() + Duration::from_secs(seconds);
                advance_to(&c.clock, due).await;
                until(|| peer.state.borrow().connects.len() == index + 2).await;
                assert!(!c.context.credentials.borrow().http_paused());
            }
            until(|| network.notification_results.get() == 8).await;
            let capped = c.clock.now() + Duration::from_secs(600);
            until(|| c.clock.deadlines.lock().unwrap().contains(&capped)).await;
            let mut record = c.store.xiaomi().load().unwrap().unwrap();
            record.ha.authorization.tokens.access_token = "replacement-token".into();
            c.store
                .xiaomi()
                .fixture_update_tokens(&record.ha_authorization().unwrap().tokens)
                .unwrap();
            c.context.adopt_credentials(record);
            until(|| peer.state.borrow().connects.len() == 9).await;
            assert_eq!(peer.state.borrow().connects[8], "replacement-token");
            until(|| network.notification_results.get() == 9).await;
            let due = c.clock.now() + Duration::from_secs(10);
            advance_to(&c.clock, due).await;

            until(|| cloud_active(&c, "one")).await;
            let old = c
                .context
                .notifications
                .borrow()
                .as_ref()
                .unwrap()
                .handle
                .clone();
            peer.send(Packet::Disconnect(Disconnect::new()));
            until(|| c.context.notifications.borrow().is_none()).await;
            let due = c.clock.now() + Duration::from_secs(10);
            advance_to(&c.clock, due).await;
            until(|| cloud_active(&c, "one")).await;
            let one = function(&c.context, "one", "outlet:2");
            let binding = crate::xiaomi::capability::PropertyBinding { siid: 2, piid: 1 };
            let work = c.context.directory.borrow().devices["one"]
                .work
                .clone()
                .unwrap();
            let read_due = c.clock.now() + Duration::from_millis(200);
            // A reconnect can queue a fresh read behind the per-device round
            // spacing. The manually controlled clock must reach that deadline.
            until(|| {
                let refresh = work.refresh.borrow().snapshot();
                one.snapshot().power() == Some(Power::Off)
                    || refresh.inflight.is_empty()
                        && refresh.pending.iter().any(|read| {
                            read.id == "outlet:2" && read.input.property() == Some(binding)
                        })
                        && c.clock.deadlines.lock().unwrap().contains(&read_due)
            })
            .await;
            if one.snapshot().power() != Some(Power::Off) {
                let reads_before = c.cloud.lock().unwrap().property_reads.len();
                c.clock.advance(Duration::from_millis(201));
                until(|| {
                    c.cloud.lock().unwrap().property_reads.len() > reads_before
                        && one.snapshot().power() == Some(Power::Off)
                })
                .await;
            }
            c.context.property_value_event(
                &super::super::super::notifications::NotificationSource::Cloud(old),
                "one",
                binding,
                &json!(true),
                None,
                false,
            );
            assert_eq!(one.snapshot().power(), Some(Power::Off));
            assert_eq!(c.cloud.lock().unwrap().tokens, 0);
        })
        .await;
    }));
}

#[test]
fn a_real_cloud_online_recovery_reopens_one_exhausted_subscription_window() {
    let (rig, listener, peer) = with_cloud_peer(&["one"]);
    let property = "device/one/up/properties_changed/2/1";
    peer.state
        .borrow_mut()
        .reject
        .insert(property.into(), SubscribeReasonCode::QuotaExceeded);
    block_on(rig.run(|c| async move {
        future::or(peer.run(&listener), async {
            until(|| {
                peer.count(property) == 4
                    && c.context.directory.borrow().devices["one"]
                        .work
                        .as_ref()
                        .unwrap()
                        .test_cloud_exhausted()
            })
            .await;
            c.clock
                .automatic
                .store(false, std::sync::atomic::Ordering::Relaxed);
            peer.state.borrow_mut().reject.remove(property);
            peer.online("one", true);
            cloud_packet_barrier(&peer, 181).await;
            assert!(
                c.context.directory.borrow().devices["one"]
                    .work
                    .as_ref()
                    .unwrap()
                    .test_cloud_exhausted()
            );
            assert_eq!(peer.count(property), 4);
            peer.online("one", false);
            until(|| {
                !c.context.directory.borrow().devices["one"]
                    .cloud_access
                    .as_ref()
                    .unwrap()
                    .online
            })
            .await;
            peer.online("one", true);
            until(|| cloud_active(&c, "one")).await;
            assert_eq!(peer.count(property), 5);
            assert!(!c.context.credentials.borrow().http_paused());
        })
        .await;
    }));
}

#[test]
fn online_subscription_exhausts_four_attempts_and_accepts_offline_after_reconnect() {
    let (rig, listener, peer) = with_cloud_peer(&["one"]);
    let online = "device/one/state/#";
    rig.clock
        .automatic
        .store(false, std::sync::atomic::Ordering::Relaxed);
    peer.state
        .borrow_mut()
        .reject
        .insert(online.into(), SubscribeReasonCode::QuotaExceeded);
    block_on(rig.run(|c| async move {
        future::or(peer.run(&listener), async {
            until(|| peer.count(online) == 1 && cloud_active(&c, "one")).await;
            for expected in 2..=4 {
                advance_to(&c.clock, c.clock.now() + Duration::from_secs(1)).await;
                until(|| peer.count(online) == expected).await;
            }
            let outlet = function(&c.context, "one", "outlet:2");
            peer.property("one", 2, true);
            until(|| outlet.snapshot().power() == Some(Power::On)).await;
            peer.state.borrow_mut().reject.remove(online);
            c.clock.advance(Duration::from_secs(2));
            c.context.changed.notify(usize::MAX);
            peer.property("one", 2, false);
            until(|| outlet.snapshot().power() == Some(Power::Off)).await;
            assert_eq!(peer.count(online), 4);

            peer.send(Packet::Disconnect(Disconnect::new()));
            until(|| c.context.notifications.borrow().is_none()).await;
            advance_to(&c.clock, c.clock.now() + Duration::from_secs(10)).await;
            until(|| peer.count(online) == 5 && cloud_active(&c, "one")).await;
            assert_eq!(peer.state.borrow().connects.len(), 2);
            peer.online("one", false);
            until(|| {
                !c.context.directory.borrow().devices["one"]
                    .cloud_access
                    .as_ref()
                    .unwrap()
                    .online
            })
            .await;
            assert_eq!(peer.count(online), 5);
        })
        .await;
    }));
}

#[test]
fn held_online_subscription_cannot_retry_after_device_access_is_revoked() {
    let (rig, listener, peer) = with_cloud_peer(&["one"]);
    let online = "device/one/state/#";
    let property = "device/one/up/properties_changed/2/1";
    peer.state.borrow_mut().hold.insert(online.into());
    block_on(rig.run(|c| async move {
        future::or(peer.run(&listener), async {
            until(|| {
                cloud_active(&c, "one")
                    && peer.count(online) == 1
                    && peer
                        .state
                        .borrow()
                        .held
                        .iter()
                        .any(|subscribe| subscribe.filters[0].path == online)
            })
            .await;
            assert_eq!(peer.count(property), 1);
            c.clock
                .automatic
                .store(false, std::sync::atomic::Ordering::Relaxed);
            let token_requests = c.cloud.lock().unwrap().tokens;
            c.cloud.lock().unwrap().property_code = -704_012_904;
            let one = function(&c.context, "one", "outlet:2");
            assert_eq!(
                one.execute(Command::On).await,
                Err(crate::device::CommandError::Rejected(
                    "cloud code -704012904".into()
                ))
            );
            until(|| {
                c.context.directory.borrow().devices["one"].cloud_forbidden
                    && !cloud_active(&c, "one")
                    && peer.state.borrow().seen.iter().any(|packet| {
                        matches!(packet, Packet::Unsubscribe(unsubscribe)
                            if unsubscribe.filters.iter().any(|filter| filter == online))
                    })
            })
            .await;

            // A late ACK belongs to the cancelled preparation, even on the same connection.
            peer.release(online);
            cloud_packet_barrier(&peer, 182).await;
            c.clock.advance(Duration::from_secs(1));
            for _ in 0..20 {
                c.context.changed.notify(usize::MAX);
                future::yield_now().await;
            }
            cloud_packet_barrier(&peer, 183).await;
            assert_eq!(
                peer.count(online),
                1,
                "a retired online preparation must not subscribe the forbidden device again"
            );
            assert_eq!(peer.count(property), 1);
            assert_eq!(c.cloud.lock().unwrap().tokens, token_requests);
            assert!(c.context.notifications.borrow().is_some());
            assert!(
                c.context.directory.borrow().devices["one"]
                    .work
                    .as_ref()
                    .unwrap()
                    .test_cloud_subscribed_empty()
            );
        })
        .await;
    }));
}
