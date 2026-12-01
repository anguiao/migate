use super::*;
use crate::xiaomi::adapter::routing::{ControlPath, PathPriority};
use crate::xiaomi::central::{CentralError, RequestOutcome, RequestStage, RequestTimeout};

#[test]
fn local_offline_or_missing_writes_revoke_only_the_target_until_a_new_list_observation() {
    for code in [-10_007, -704_042_001, -704_042_011, -704_090_001] {
        let rig = Rig::new(true, &["one", "two"]);
        rig.cloud
            .lock()
            .unwrap()
            .online
            .extend(["one".into(), "two".into()]);
        block_on(rig.run(|c| async move {
            c.announce();
            let control = &c;
            c.peer(Rc::new(Peer::default()), |peer| async move {
                initialized(control, &peer, &["one", "two"]).await;
                until(|| control.context.cloud_candidate("one", true).is_ok()).await;
                control
                    .clock
                    .automatic
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                let one = function(&control.context, "one", "outlet:2");
                let two = function(&control.context, "two", "outlet:2");
                peer.state.borrow_mut().hold_writes = true;
                let mut failed = Box::pin(one.execute(Command::On));
                assert!(poll_once(failed.as_mut()).await.is_none());
                peer.release("one", 2, accepted("one", 2, code)).await;
                assert!(matches!(
                    failed.await,
                    Err(crate::device::CommandError::Rejected(_))
                ));
                assert_eq!(control.context.priority(), PathPriority::LocalFirst);
                assert_eq!(one.snapshot().availability, Availability::Available);
                assert!(matches!(
                    control.context.control_path("one"),
                    Some(ControlPath::Cloud(_))
                ));
                assert!(control.cloud.lock().unwrap().property_writes.is_empty());
                peer.state.borrow_mut().hold_writes = false;
                two.execute(Command::On).await.unwrap();
                one.execute(Command::Off).await.unwrap();
                assert_eq!(peer.count("rpcReq", "one", 2), 1);
                assert_eq!(peer.count("rpcReq", "two", 2), 1);
                assert_eq!(control.cloud.lock().unwrap().property_writes.len(), 1);

                peer.list_changed(&["one"]);
                until(|| {
                    matches!(
                        control.context.control_path("one"),
                        Some(ControlPath::Local(_))
                    )
                })
                .await;
                one.execute(Command::On).await.unwrap();
                assert_eq!(peer.count("rpcReq", "one", 2), 2);
                assert_eq!(control.cloud.lock().unwrap().property_writes.len(), 1);
            })
            .await;
        }));
    }
}

#[test]
fn local_business_rejections_and_device_operation_timeouts_keep_the_local_candidate() {
    for code in [-7, -704_030_023, -704_053_036, -704_083_036] {
        let rig = Rig::new(true, &["one"]);
        rig.cloud.lock().unwrap().online.insert("one".into());
        block_on(rig.run(|c| async move {
            c.announce();
            let control = &c;
            c.peer(Rc::new(Peer::default()), |peer| async move {
                initialized(control, &peer, &["one"]).await;
                until(|| control.context.cloud_candidate("one", true).is_ok()).await;
                peer.state.borrow_mut().hold_writes = true;
                let one = function(&control.context, "one", "outlet:2");
                let mut failed = Box::pin(one.execute(Command::On));
                assert!(poll_once(failed.as_mut()).await.is_none());
                peer.release("one", 2, accepted("one", 2, code)).await;
                assert!(matches!(
                    failed.await,
                    Err(crate::device::CommandError::Rejected(_))
                ));
                assert_eq!(control.context.priority(), PathPriority::LocalFirst);
                assert!(matches!(
                    control.context.control_path("one"),
                    Some(ControlPath::Local(_))
                ));
                peer.state.borrow_mut().hold_writes = false;
                one.execute(Command::Off).await.unwrap();
                assert_eq!(peer.count("rpcReq", "one", 2), 2);
                assert!(control.cloud.lock().unwrap().property_writes.is_empty());
            })
            .await;
        }));
    }
}

#[test]
fn local_device_offline_reads_continue_over_cloud_without_degrading_other_devices() {
    let rig = Rig::new(true, &["one", "two"]);
    rig.cloud
        .lock()
        .unwrap()
        .online
        .extend(["one".into(), "two".into()]);
    block_on(rig.run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(Rc::new(Peer::default()), |peer| async move {
            initialized(control, &peer, &["one", "two"]).await;
            until(|| control.context.cloud_candidate("one", true).is_ok()).await;
            until(|| {
                control
                    .context
                    .directory
                    .borrow()
                    .devices
                    .values()
                    .all(|slot| {
                        slot.work.as_ref().is_none_or(|work| {
                            work.refresh.borrow().snapshot().inflight.is_empty()
                                && work.refresh.borrow().snapshot().pending.is_empty()
                        })
                    })
            })
            .await;
            peer.state.borrow_mut().hold_reads = true;
            let one = function(&control.context, "one", "outlet:2");
            let work = control.context.directory.borrow().devices["one"]
                .work
                .clone()
                .unwrap();
            control
                .cloud
                .lock()
                .unwrap()
                .read_values
                .insert(("one".into(), 2, 1), true);
            work.refresh();
            peer.release("one", 2, json!({"error":{"code":-704042011}}))
                .await;
            peer.state.borrow_mut().hold_reads = false;
            until(|| one.snapshot().power() == Some(Power::On)).await;
            assert_eq!(control.context.priority(), PathPriority::LocalFirst);
            assert!(matches!(
                control.context.read_path("one"),
                Some(ControlPath::Cloud(_))
            ));
            assert!(matches!(
                control.context.read_path("two"),
                Some(ControlPath::Local(_))
            ));
            let reads = peer.count("get", "one", 2);
            peer.state.borrow_mut().hold_reads = false;
            peer.list_changed(&["one"]);
            until(|| {
                matches!(
                    control.context.read_path("one"),
                    Some(ControlPath::Local(_))
                )
            })
            .await;
            work.refresh();
            until(|| peer.count("get", "one", 2) > reads).await;
            until(|| one.snapshot().power() == Some(Power::Off)).await;
        })
        .await;
    }));
}

#[test]
fn background_property_timeout_keeps_the_hub_route_but_device_offline_still_revokes_it() {
    for code in [-10_007, -704_042_001, -704_042_011, -704_090_001] {
        let rig = Rig::new(true, &["one"]);
        let context = &rig.source.context;
        let handle = install_memory_hub(&rig);
        let work = context.directory.borrow().devices["one"]
            .work
            .clone()
            .unwrap();
        context.local_device_outcome(
            &handle,
            &work,
            &RequestOutcome::<()> {
                result: Err(CentralError::Timeout),
                stage: RequestStage::MayHaveBeenSent,
                timeout: Some(RequestTimeout::Response),
            },
        );
        assert_eq!(context.priority(), PathPriority::LocalFirst);
        assert!(context.local_candidate("one", false).is_ok());

        context.local_device_outcome(
            &handle,
            &work,
            &RequestOutcome::<()> {
                result: Err(CentralError::Rejected(code)),
                stage: RequestStage::BusinessResult,
                timeout: None,
            },
        );
        assert_eq!(context.priority(), PathPriority::LocalFirst);
        assert!(context.local_candidate("one", false).is_err());
        assert!(
            !context
                .hub
                .borrow()
                .access("one")
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .online
        );
    }
}

#[test]
fn stale_local_device_errors_cannot_revoke_current_access() {
    for stale in 0..2 {
        let rig = Rig::new(true, &["one"]);
        let context = &rig.source.context;
        let handle = install_memory_hub(&rig);
        let work = context.directory.borrow().devices["one"]
            .work
            .clone()
            .unwrap();
        match stale {
            0 => {
                // A different current connection makes the captured one stale.
                install_memory_hub(&rig);
            }
            _ => work.life.close(),
        }
        context.local_device_outcome(
            &handle,
            &work,
            &RequestOutcome::<()> {
                result: Err(CentralError::Rejected(-704_042_011)),
                stage: RequestStage::BusinessResult,
                timeout: None,
            },
        );
        assert!(
            context
                .hub
                .borrow()
                .access("one")
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .online
        );
        assert_eq!(context.priority(), PathPriority::LocalFirst);
    }
}
