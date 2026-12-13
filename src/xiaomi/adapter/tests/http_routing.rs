use super::*;
use crate::xiaomi::cloud::{CloudError, CloudErrorKind};

async fn cloud_ready(c: &Control, dids: &[&str]) {
    until(|| {
        dids.iter().all(|did| {
            c.context
                .physical(&DeviceKey::new("xiaomi", *did))
                .unwrap()
                .functions()[0]
                .snapshot()
                .availability
                == Availability::Available
        })
    })
    .await;
}

#[test]
fn ble_and_proxy_cloud_routes_ignore_the_online_flag_for_writable_properties() {
    // Exercise the routing contract without assigning a BLE or proxy DID to a specific model.
    let dids = ["blt.device", "proxy.device"];
    let devices = dids.map(|did| (did, "example.light", Rig::on_off_contract()));
    let (rig, listener, cloud) = with_cloud_rig(Rig::catalog(true, &dids, &devices));
    rig.cloud.lock().unwrap().online.clear();
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            for did in dids {
                let light = function(&c.context, did, "light:2");
                until(|| cloud_active(&c, did) && light.snapshot().power() == Some(Power::Off))
                    .await;
                let routes = c.context.device_routes(did);
                assert_eq!(routes.physical_online, None);
                assert_eq!(routes.control.selected_kind(), Some(PathKind::Cloud));
                assert_eq!(routes.read.selected_kind(), Some(PathKind::Cloud));
                assert_eq!(routes.notification_source, Some(PathKind::Cloud));
                assert_eq!(cloud.count(&format!("device/{did}/state/#")), 0);
                let before = c.cloud.lock().unwrap().infos;
                c.cloud.lock().unwrap().property_code = -704_042_011;
                assert!(matches!(
                    light.execute(Command::On).await,
                    Err(crate::device::CommandError::Rejected(_))
                ));
                until(|| {
                    c.cloud.lock().unwrap().infos > before
                        && c.context.directory.borrow().devices[did]
                            .online_check
                            .is_none()
                })
                .await;
                assert_eq!(c.context.device_routes(did).physical_online, None);
                c.cloud.lock().unwrap().property_code = 0;
                light.execute(Command::On).await.unwrap();
            }
            assert_eq!(c.cloud.lock().unwrap().numeric_writes.len(), 2 * dids.len());
        })
        .await;
    }));
}

#[test]
fn successful_write_from_replaced_identical_session_does_not_change_new_generation_state() {
    let rig = Rig::new(true, &["one"]);
    rig.enable_recovery();
    rig.cloud.lock().unwrap().online.insert("one".into());
    let (release, gate) = flume::bounded(1);
    block_on(rig.run(|c| async move {
        cloud_ready(&c, &["one"]).await;
        let one = function(&c.context, "one", "outlet:2");
        until(|| one.snapshot().power() == Some(Power::Off)).await;
        c.clock
            .automatic
            .store(false, std::sync::atomic::Ordering::Relaxed);
        c.cloud.lock().unwrap().property_gate = Some(gate);
        let mut command = Box::pin(one.execute(Command::On));
        assert!(poll_once(command.as_mut()).await.is_none());
        until(|| c.cloud.lock().unwrap().property_writes.len() == 1).await;
        let record = c.store.xiaomi().load().unwrap().unwrap();
        c.store
            .xiaomi()
            .update_recovery(&record.recovery.credentials, &record.mijia)
            .unwrap();
        c.context.adopt_credentials(record);
        release.send(()).unwrap();
        command.await.unwrap();
        assert_eq!(one.snapshot().power(), Some(Power::Off));
        assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 1);
    }));
}

#[test]
fn concurrent_unauthorized_writes_share_one_mijia_recovery_without_replay() {
    let rig = Rig::new(true, &["one", "two"]);
    rig.enable_recovery();
    rig.cloud
        .lock()
        .unwrap()
        .online
        .extend(["one".into(), "two".into()]);
    let (release_writes, writes_gate) = flume::bounded(2);
    let (release_restore, restore_gate) = flume::bounded(1);
    block_on(rig.run(|c| async move {
        cloud_ready(&c, &["one", "two"]).await;
        let old_generation = c
            .store
            .xiaomi()
            .current_snapshot()
            .mijia_generation()
            .unwrap();
        let before_tokens = c.cloud.lock().unwrap().tokens;
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.property_status = 401;
            cloud.property_gate = Some(writes_gate);
            cloud.restore_gate = Some(restore_gate);
        }
        let one = function(&c.context, "one", "outlet:2");
        let two = function(&c.context, "two", "outlet:2");
        let writes = async {
            let (first, second) =
                future::zip(one.execute(Command::On), two.execute(Command::On)).await;
            assert!(first.is_err());
            assert!(second.is_err());
        };
        let restore = async {
            until(|| c.cloud.lock().unwrap().property_writes.len() == 2).await;
            release_writes.send(()).unwrap();
            release_writes.send(()).unwrap();
            until(|| c.cloud.lock().unwrap().restores == 1).await;
            assert_eq!(c.cloud.lock().unwrap().tokens, before_tokens);
            {
                let mut cloud = c.cloud.lock().unwrap();
                cloud.property_status = 200;
                cloud.property_gate = None;
            }
            release_restore.send(()).unwrap();
            until(|| {
                c.store.xiaomi().current_snapshot().mijia_generation() != Some(old_generation)
            })
            .await;
            until(|| c.context.cloud_candidate("one", true).is_ok()).await;
            let cloud = c.cloud.lock().unwrap();
            assert_eq!(cloud.restores, 1);
            assert_eq!(cloud.sts_requests, 1);
            assert_eq!(cloud.property_writes.len(), 2);
        };
        future::zip(writes, restore).await;
        one.execute(Command::On).await.unwrap();
        assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 3);
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.property_status = 401;
            cloud.restore_status = 401;
            cloud.restore_gate = None;
        }
        assert!(two.execute(Command::Off).await.is_err());
        until(|| {
            matches!(
                c.context.diagnostics().auth.mijia,
                crate::xiaomi::auth::AuthenticationState::SignInRequired(_)
            )
        })
        .await;
        assert_eq!(c.cloud.lock().unwrap().restores, 2);
        assert_eq!(c.cloud.lock().unwrap().tokens, 0);
        assert!(
            c.store
                .xiaomi()
                .load()
                .unwrap()
                .unwrap()
                .recovery
                .stop
                .is_some()
        );
        assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 4);
    }));
}

#[test]
fn device_http_remains_usable_with_stopped_ha_authorization() {
    let rig = Rig::new(true, &["one"]);
    rig.cloud.lock().unwrap().online.insert("one".into());
    let mut record = rig.store.xiaomi().load().unwrap().unwrap();
    record.ha.stopped = true;
    rig.store.xiaomi().fixture_replace(&record).unwrap();
    rig.source.context.adopt_credentials(record);
    block_on(rig.run(|c| async move {
        cloud_ready(&c, &["one"]).await;
        function(&c.context, "one", "outlet:2")
            .execute(Command::On)
            .await
            .unwrap();
        assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 1);
        assert_eq!(c.cloud.lock().unwrap().tokens, 0);
    }));
}

#[test]
fn background_property_http_failure_keeps_both_cloud_controls_available() {
    let rig = Rig::new(true, &["one", "two"]);
    rig.cloud
        .lock()
        .unwrap()
        .online
        .extend(["one".into(), "two".into()]);
    block_on(rig.run(|c| async move {
        cloud_ready(&c, &["one", "two"]).await;
        let token = c.context.mijia_path().unwrap();
        let work = c.context.directory.borrow().devices["one"]
            .work
            .clone()
            .unwrap();
        for kind in [
            CloudErrorKind::HttpStatus(408),
            CloudErrorKind::HttpStatus(429),
            CloudErrorKind::HttpStatus(500),
            CloudErrorKind::HttpStatus(503),
            CloudErrorKind::Network,
            CloudErrorKind::Timeout,
        ] {
            let error = CloudError::new("get properties", kind);
            c.context.cloud_property_read_error(&token, &work, &error);
            assert!(!c.context.credentials.borrow().http_paused());
            assert!(c.context.cloud_candidate("one", true).is_ok());
            assert!(c.context.cloud_candidate("two", true).is_ok());
        }
        function(&c.context, "one", "outlet:2")
            .execute(Command::On)
            .await
            .unwrap();
        function(&c.context, "two", "outlet:2")
            .execute(Command::On)
            .await
            .unwrap();
        assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 2);
    }));
}

#[test]
fn offline_write_rechecks_only_the_target_without_replaying_or_assuming_it_is_offline() {
    let rig = Rig::new(true, &["one", "two"]);
    rig.cloud
        .lock()
        .unwrap()
        .online
        .extend(["one".into(), "two".into()]);
    block_on(rig.run(|c| async move {
        cloud_ready(&c, &["one", "two"]).await;
        let one = function(&c.context, "one", "outlet:2");
        until(|| one.snapshot().power() == Some(Power::Off)).await;
        let (release, gate) = flume::bounded(1);
        let (homes, infos) = {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.property_code = -704_042_011;
            cloud.info_gate = Some(gate);
            (cloud.homes, cloud.infos)
        };
        assert_eq!(
            one.execute(Command::On).await,
            Err(crate::device::CommandError::Rejected(
                "cloud code -704042011".into()
            ))
        );
        until(|| c.cloud.lock().unwrap().infos > infos).await;
        assert_eq!(one.snapshot().availability, Availability::Available);
        {
            let mut cloud = c.cloud.lock().unwrap();
            assert_eq!(cloud.infos, infos + 1);
            assert_eq!(cloud.last_info_dids, json!(["one"]));
            assert_eq!(cloud.homes, homes);
            cloud.info_gate = None;
            cloud.property_code = 0;
        }
        release.send(()).unwrap();
        until(|| {
            c.context.directory.borrow().devices["one"]
                .online_check
                .is_none()
        })
        .await;
        assert_eq!(one.snapshot().power(), Some(Power::Off));
        assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 1);
        one.execute(Command::On).await.unwrap();
        assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 2);
    }));
}

#[test]
fn an_online_check_cannot_override_newer_notifications_or_permission_errors() {
    let dids = ["one", "two", "three"];
    let (rig, listener, peer) = with_cloud_peer(&dids);
    block_on(rig.run(|c| async move {
        future::or(peer.run(&listener), async {
            cloud_ready(&c, &dids).await;
            until(|| cloud_active(&c, "one")).await;
            let (release, gate) = flume::bounded(1);
            let before = {
                let mut state = c.cloud.lock().unwrap();
                state.omitted_info.insert("three".into());
                state.info_gate = Some(gate);
                state.infos
            };
            let token = c.context.mijia_path().unwrap();
            let rejected = |did, code| {
                c.context.cloud_error(
                    &token,
                    Some(did),
                    &CloudError::new("get properties", CloudErrorKind::PropertyRejected(code)),
                );
            };
            for did in dids {
                rejected(did, -704_042_011);
            }
            until(|| c.cloud.lock().unwrap().infos > before).await;
            rejected("one", -704_042_011);
            peer.online("one", false);
            until(|| c.context.device_routes("one").physical_online == Some(false)).await;
            rejected("two", -704_012_904);
            release.send(()).unwrap();
            until(|| {
                c.context.directory.borrow().devices["three"]
                    .cloud_access
                    .is_none()
            })
            .await;
            assert_eq!(c.cloud.lock().unwrap().infos, before + 1);
            assert_eq!(c.context.device_routes("one").physical_online, Some(false));
            assert!(c.context.directory.borrow().devices["two"].cloud_forbidden);
            for did in dids {
                assert!(c.context.cloud_candidate(did, true).is_err());
                assert!(c.context.cloud_candidate(did, false).is_err());
            }
        })
        .await;
    }));
}

#[test]
fn background_permission_errors_revoke_only_current_device_access() {
    for code in [-704_010_000, -704_012_904, -704_012_905] {
        let rig = Rig::new(true, &["one", "two"]);
        rig.cloud
            .lock()
            .unwrap()
            .online
            .extend(["one".into(), "two".into()]);
        block_on(rig.run(|c| async move {
            cloud_ready(&c, &["one", "two"]).await;
            let token = c.context.mijia_path().unwrap();
            let mut stale = token.clone();
            stale.generation = token.generation.wrapping_add(1);
            let work = c.context.directory.borrow().devices["one"]
                .work
                .clone()
                .unwrap();
            let error = CloudError::new("get properties", CloudErrorKind::PropertyRejected(code));

            c.context.cloud_property_read_error(&stale, &work, &error);
            assert!(c.context.cloud_candidate("one", true).is_ok());
            c.context.cloud_property_read_error(&token, &work, &error);
            assert!(c.context.cloud_candidate("one", true).is_err());
            assert!(c.context.cloud_candidate("two", true).is_ok());
            assert!(!c.context.credentials.borrow().http_paused());
        }));
    }
}

#[test]
fn retired_background_read_keeps_device_access_but_current_token_rejection_is_processed() {
    let rig = Rig::new(true, &["one"]);
    rig.cloud.lock().unwrap().online.insert("one".into());
    block_on(rig.run(|c| async move {
        cloud_ready(&c, &["one"]).await;
        let token = c.context.mijia_path().unwrap();
        let mut stale = token.clone();
        stale.generation = token.generation.wrapping_add(1);
        let work = c.context.directory.borrow().devices["one"]
            .work
            .clone()
            .unwrap();
        let offline = CloudError::new(
            "get properties",
            CloudErrorKind::PropertyRejected(-704_042_011),
        );
        let unauthorized = CloudError::new("get properties", CloudErrorKind::Unauthorized);
        c.context.cloud_property_read_error(&stale, &work, &offline);
        assert!(
            c.context.directory.borrow().devices["one"]
                .online_check
                .is_none()
        );
        work.life.close();
        c.context.cloud_property_read_error(&token, &work, &offline);
        assert!(
            c.context.directory.borrow().devices["one"]
                .online_check
                .is_none()
        );
        assert!(
            c.context.directory.borrow().devices["one"]
                .cloud_access
                .as_ref()
                .unwrap()
                .online
        );
        c.context
            .cloud_property_read_error(&stale, &work, &unauthorized);
        assert!(c.context.credentials.borrow().mijia_rejected().is_none());
        c.context
            .cloud_property_read_error(&token, &work, &unauthorized);
        assert_eq!(
            c.context.credentials.borrow().mijia_rejected(),
            Some(token.generation)
        );
    }));
}

#[test]
fn a_closed_outlet_does_not_observe_a_late_cloud_write_receipt() {
    let rig = Rig::new(true, &["one"]);
    rig.cloud.lock().unwrap().online.insert("one".into());
    let (release, gate) = flume::bounded(1);
    block_on(rig.run(|c| async move {
        cloud_ready(&c, &["one"]).await;
        let one = function(&c.context, "one", "outlet:2");
        until(|| one.snapshot().power() == Some(Power::Off)).await;
        c.clock
            .automatic
            .store(false, std::sync::atomic::Ordering::Relaxed);
        c.cloud.lock().unwrap().property_gate = Some(gate);
        let mut command = Box::pin(one.execute(Command::On));
        assert!(poll_once(command.as_mut()).await.is_none());
        until(|| c.cloud.lock().unwrap().property_writes.len() == 1).await;
        let record = c.context.directory.borrow().devices["one"]
            .work
            .clone()
            .unwrap();
        record.current_sink().close();
        assert!(poll_once(command.as_mut()).await.is_none());
        release.send(()).unwrap();
        command.await.unwrap();
        until(|| {
            let status = c
                .context
                .commands
                .snapshot("one", ["outlet:2".to_owned()].into_iter());
            status[0].inflight.is_none()
                && status[0]
                    .last
                    .as_ref()
                    .is_some_and(|last| last.result == Some(Ok(())))
        })
        .await;
        assert_eq!(one.snapshot().power(), Some(Power::Off));
    }));
}

#[test]
fn http_temporary_failure_pauses_the_account_until_a_complete_scoped_sync() {
    let rig = Rig::new(true, &["one", "two"]);
    rig.cloud
        .lock()
        .unwrap()
        .online
        .extend(["one".into(), "two".into()]);
    block_on(rig.run(|c| async move {
        cloud_ready(&c, &["one", "two"]).await;
        c.clock
            .automatic
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let one = function(&c.context, "one", "outlet:2");
        let two = function(&c.context, "two", "outlet:2");
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.property_status = 503;
            cloud.info_partial = true;
        }
        assert!(one.execute(Command::On).await.is_err());
        assert!(matches!(
            one.snapshot().availability,
            Availability::Unavailable(_)
        ));
        assert!(matches!(
            two.snapshot().availability,
            Availability::Unavailable(_)
        ));
        assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 1);
        let infos = c.cloud.lock().unwrap().infos;
        c.clock.advance(Duration::from_secs(1));
        until(|| c.cloud.lock().unwrap().infos > infos).await;
        until(|| c.context.diagnostics().catalog_problem.is_some()).await;
        assert!(
            c.context
                .physical(&DeviceKey::new("xiaomi", "two"))
                .is_some()
        );
        assert!(matches!(
            one.snapshot().availability,
            Availability::Unavailable(_)
        ));
        assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 1);
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.info_partial = false;
            cloud.members = vec!["one".into()];
            cloud.property_status = 200;
        }
        c.clock.advance(Duration::from_secs(2));
        c.context.request_sync();
        cloud_ready(&c, &["one"]).await;
        assert!(
            c.context
                .physical(&DeviceKey::new("xiaomi", "two"))
                .is_none()
        );
        assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 1);
        one.execute(Command::On).await.unwrap();
        assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 2);
    }));
}

#[test]
fn http_permission_errors_only_suspend_the_target_and_other_business_errors_keep_it_available() {
    for code in [-704_010_000, -704_012_904, -9] {
        let rig = Rig::new(true, &["one", "two"]);
        rig.cloud
            .lock()
            .unwrap()
            .online
            .extend(["one".into(), "two".into()]);
        block_on(rig.run(|c| async move {
            cloud_ready(&c, &["one", "two"]).await;
            c.clock
                .automatic
                .store(false, std::sync::atomic::Ordering::Relaxed);
            let one = function(&c.context, "one", "outlet:2");
            let two = function(&c.context, "two", "outlet:2");
            until(|| one.snapshot().power() == Some(Power::Off)).await;
            let token_refreshes = c.cloud.lock().unwrap().tokens;
            c.cloud.lock().unwrap().property_code = code;
            assert!(matches!(
                one.execute(Command::On).await,
                Err(crate::device::CommandError::Rejected(_))
            ));
            assert_eq!(two.snapshot().availability, Availability::Available);
            if code == -9 {
                assert_eq!(one.snapshot().availability, Availability::Available);
            } else {
                assert!(matches!(
                    one.snapshot().availability,
                    Availability::Unavailable(_)
                ));
                assert!(c.context.cloud_candidate("one", true).is_err());
                assert!(matches!(
                    one.execute(Command::Off).await,
                    Err(crate::device::CommandError::Unavailable(_))
                ));
                assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 1);
            }
            assert_eq!(c.cloud.lock().unwrap().tokens, token_refreshes);
            c.cloud.lock().unwrap().property_code = 0;
            two.execute(Command::Off).await.unwrap();
            assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 2);
            assert_eq!(one.snapshot().power(), Some(Power::Off));
        }));
    }
}

#[test]
fn cloud_only_members_publish_offline_and_readd_as_new_accessories() {
    let rig = Rig::new(true, &["one"]);
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.members.push("multi".into());
        cloud.names.insert("multi".into(), "Cloud strip".into());
    }
    block_on(rig.run(|c| async move {
        let key = DeviceKey::new("xiaomi", "multi");
        until(|| c.context.physical(&key).is_some()).await;
        assert!(c.context.hub.borrow().session().is_none());
        let physical = c.context.physical(&key).unwrap();
        assert_eq!(physical.description().label(), "Cloud strip");
        assert_eq!(physical.functions().len(), 3);
        for function in physical.functions() {
            assert_eq!(function.snapshot().power(), Some(Power::Unknown));
            assert!(matches!(
                function.snapshot().availability,
                Availability::Unavailable(_)
            ));
        }
        let usb = function(&c.context, "multi", "outlet:9");
        assert!(matches!(
            usb.execute(Command::On).await,
            Err(crate::device::CommandError::Unavailable(_))
        ));
        assert!(c.cloud.lock().unwrap().property_writes.is_empty());
        assert!(c.cloud.lock().unwrap().property_reads.is_empty());
        c.cloud.lock().unwrap().online.insert("multi".into());
        c.context.request_sync();
        until(|| usb.snapshot().availability == Availability::Available).await;
        usb.execute(Command::On).await.unwrap();
        assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 1);
        c.publication
            .rename(&key, "Controller saved strip")
            .unwrap();
        let before = c.store.devices().load_configuration().unwrap();
        let previous = before.device(&key).unwrap();
        c.cloud.lock().unwrap().members = vec!["one".into()];
        c.context.request_sync();
        until(|| c.context.physical(&key).is_none()).await;
        assert!(
            !c.store
                .devices()
                .load_configuration()
                .unwrap()
                .derive()
                .published
                .contains(&key)
        );
        assert!(
            c.store
                .devices()
                .load_configuration()
                .unwrap()
                .device(&key)
                .is_none()
        );
        assert_eq!(
            usb.execute(Command::On).await,
            Err(crate::device::CommandError::Cancelled)
        );
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.members.push("multi".into());
            cloud.names.insert("multi".into(), "New cloud name".into());
        }
        c.context.request_sync();
        until(|| c.context.physical(&key).is_some()).await;
        let after = c
            .store
            .devices()
            .load_configuration()
            .unwrap()
            .device(&key)
            .unwrap()
            .clone();
        assert_ne!(after.unique_id, previous.unique_id);
        assert!(after.endpoint > before.max_endpoint);
        assert!(
            after
                .functions
                .iter()
                .all(|function| function.endpoint > before.max_endpoint)
        );
        assert_eq!(after.label, "New cloud name");
        assert_eq!(
            c.context.physical(&key).unwrap().description().label(),
            "New cloud name"
        );
        assert!(c.context.hub.borrow().session().is_none());
        assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 1);
    }));
}

#[test]
fn runtime_identity_and_home_scope_failures_retire_cloud_eligibility_and_preserve_local() {
    for mode in 0..3 {
        let rig = Rig::new(true, &["one"]);
        rig.cloud.lock().unwrap().online.insert("one".into());
        block_on(rig.run(|c| async move {
            cloud_ready(&c, &["one"]).await;
            c.announce();
            let control = &c;
            c.peer(Rc::new(Peer::default()), |peer| async move {
                initialized(control, &peer, &["one"]).await;
                {
                    let mut cloud = control.cloud.lock().unwrap();
                    cloud.foreign = mode == 0;
                    cloud.missing_home = mode == 1;
                    cloud.other_home = mode == 2;
                }
                control.context.request_sync();
                until(|| {
                    if mode == 2 {
                        control.context.diagnostics().catalog_problem.is_some()
                    } else {
                        matches!(
                            control.context.diagnostics().auth.mijia,
                            crate::xiaomi::auth::AuthenticationState::Unavailable(_)
                        )
                    }
                })
                .await;
                assert!(matches!(
                    control.context.control_path("one"),
                    Some(super::super::routing::ControlPath::Local(_))
                ));
                let one = function(&control.context, "one", "outlet:2");
                one.execute(Command::On).await.unwrap();
                assert_eq!(peer.count("rpcReq", "one", 2), 1);
                peer.state.borrow_mut().online.insert("one".into(), false);
                peer.list_changed(&["one"]);
                until(|| {
                    control
                        .context
                        .hub
                        .borrow()
                        .access("one")
                        .as_ref()
                        .is_some_and(|access| access.as_ref().is_ok_and(|access| !access.online))
                })
                .await;
                assert!(matches!(
                    one.snapshot().availability,
                    Availability::Unavailable(_)
                ));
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
                        .derive()
                        .published
                        .contains(&DeviceKey::new("xiaomi", "one"))
                );
                assert!(control.cloud.lock().unwrap().property_writes.is_empty());
            })
            .await;
        }));
    }
}

#[test]
fn temporary_directory_failures_pause_existing_http_candidates_until_sync_recovers() {
    let rig = Rig::new(true, &["one"]);
    rig.cloud.lock().unwrap().online.insert("one".into());
    block_on(rig.run(|c| async move {
        cloud_ready(&c, &["one"]).await;
        // Settle the ordinary startup read before freezing the clock, so the
        // directory failure below is the only HTTP pause under test.
        until(|| function(&c.context, "one", "outlet:2").snapshot().power() == Some(Power::Off))
            .await;
        c.clock
            .automatic
            .store(false, std::sync::atomic::Ordering::Relaxed);
        c.cloud.lock().unwrap().status = 503;
        c.context.request_sync();
        until(|| {
            matches!(
                c.context.diagnostics().auth.mijia,
                crate::xiaomi::auth::AuthenticationState::Unavailable(_)
            )
        })
        .await;
        let one = function(&c.context, "one", "outlet:2");
        assert!(matches!(
            one.snapshot().availability,
            Availability::Unavailable(_)
        ));
        assert!(
            c.context
                .physical(&DeviceKey::new("xiaomi", "one"))
                .is_some()
        );
        c.cloud.lock().unwrap().status = 200;
        c.clock.advance(Duration::from_secs(1));
        cloud_ready(&c, &["one"]).await;
        assert!(c.cloud.lock().unwrap().property_writes.is_empty());
        one.execute(Command::On).await.unwrap();
        assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 1);
    }));
}

#[test]
fn published_devices_restore_cloud_control_without_a_local_gateway() {
    let rig = Rig::new(true, &["one", "multi"]);
    rig.cloud
        .lock()
        .unwrap()
        .online
        .extend(["one".into(), "multi".into()]);
    block_on(rig.run(|c| async move {
        let before = c
            .store
            .devices()
            .load_configuration()
            .unwrap()
            .device(&DeviceKey::new("xiaomi", "one"))
            .unwrap()
            .clone();
        until(|| c.cloud.lock().unwrap().homes > 0).await;
        cloud_ready(&c, &["one", "multi"]).await;
        assert!(c.context.hub.borrow().session().is_none());
        let one = function(&c.context, "one", "outlet:2");
        assert_eq!(one.snapshot().availability, Availability::Available);
        until(|| one.snapshot().power() == Some(Power::Off)).await;
        let (_hold_reads, read_gate) = flume::bounded(2);
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud
                .read_gates
                .insert(("one".into(), 2, 1), read_gate.clone());
            cloud.read_gates.insert(("multi".into(), 9, 1), read_gate);
        }
        one.execute(Command::On).await.unwrap();
        let usb = function(&c.context, "multi", "outlet:9");
        usb.execute(Command::Off).await.unwrap();
        assert_eq!(one.snapshot().power(), Some(Power::On));
        assert_eq!(usb.snapshot().power(), Some(Power::Off));
        assert_eq!(c.cloud.lock().unwrap().property_writes.len(), 2);
        assert_eq!(
            c.store
                .devices()
                .load_configuration()
                .unwrap()
                .device(&DeviceKey::new("xiaomi", "one"))
                .unwrap(),
            &before
        );
    }));
}

#[test]
fn old_cloud_write_rejections_do_not_revoke_a_replacement_native_instance() {
    for code in [-704_042_011, -704_010_000, -704_012_904] {
        let rig = Rig::light("yeelink.light.strip6");
        rig.cloud.lock().unwrap().online.insert("one".into());
        let (release, gate) = flume::bounded(1);
        block_on(rig.run(|c| async move {
            cloud_ready(&c, &["one"]).await;
            let one = function(&c.context, "one", "light:2");
            until(|| one.snapshot().power() == Some(Power::Off)).await;
            c.clock
                .automatic
                .store(false, std::sync::atomic::Ordering::Relaxed);
            {
                let mut cloud = c.cloud.lock().unwrap();
                cloud.property_code = code;
                cloud.property_gate = Some(gate);
            }
            let mut old = Box::pin(one.execute(Command::On));
            assert!(poll_once(old.as_mut()).await.is_none());
            until(|| c.cloud.lock().unwrap().numeric_writes.len() == 1).await;
            let old_physical = c
                .context
                .physical(&DeviceKey::new("xiaomi", "one"))
                .unwrap();

            {
                let mut cloud = c.cloud.lock().unwrap();
                cloud.property_code = 0;
                cloud.property_gate = None;
                cloud.read_values.insert(("one".into(), 2, 1), true);
                cloud.raw_values.insert(("one".into(), 2, 4), json!(6000));
            }
            c.upgrade_strip6();
            let current_physical = loop {
                let current = c
                    .context
                    .physical(&DeviceKey::new("xiaomi", "one"))
                    .unwrap();
                if !old_physical.same_instance(&current) {
                    break current;
                }
                future::yield_now().await;
            };
            let current = current_physical.function("light:2").unwrap();
            // The replacement's cloud read waits for the device's next round.
            c.clock.advance(Duration::from_millis(201));
            until(|| current.snapshot().power() == Some(Power::On)).await;
            assert!(c.context.cloud_candidate("one", true).is_ok());
            // The sent light receipt is still owned by the original request;
            // release it only after the replacement instance is serving.
            release.send(()).unwrap();
            assert_eq!(
                old.await,
                Err(crate::device::CommandError::Rejected(format!(
                    "cloud code {code}"
                )))
            );
            until(|| {
                let status = c
                    .context
                    .commands
                    .snapshot("one", ["light:2".to_owned()].into_iter());
                status[0].inflight.is_none()
                    && status[0]
                        .last
                        .as_ref()
                        .is_some_and(|last| last.result.is_some())
            })
            .await;
            assert!(c.context.cloud_candidate("one", true).is_ok());
            assert_eq!(current.snapshot().availability, Availability::Available);
            assert_eq!(current.snapshot().power(), Some(Power::On));
            assert_eq!(c.cloud.lock().unwrap().numeric_writes.len(), 1);
            current.execute(Command::Off).await.unwrap();
            let writes = &c.cloud.lock().unwrap().numeric_writes;
            assert_eq!(writes.len(), 2);
            assert_eq!(writes[1].0[0]["siid"], 2);
            assert_eq!(writes[1].0[0]["piid"], 1);
            assert_eq!(writes[1].0[0]["value"], json!(false));
        }));
    }
}
