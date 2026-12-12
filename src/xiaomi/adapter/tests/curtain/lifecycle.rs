use super::*;

#[test]
fn curtain_rejection_and_timeout_are_reported_without_replay() {
    use crate::device::{CommandError, CurtainCommand};
    use std::sync::atomic::Ordering;
    let rig = rig();
    rig.network.use_short_gateway_request_timeout();
    block_on(rig.run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(peer(), |peer| async move {
            settled(control).await;
            // Keep periodic feedback out of the snapshot while the real request times out.
            control.clock.automatic.store(false, Ordering::Relaxed);
            let function = function(&control.context, "one", "curtain:2");
            let before = function.snapshot().curtain();
            peer.state.borrow_mut().hold_writes = true;
            let rejected = function
                .begin_curtain(CurtainCommand::Target(11.0))
                .unwrap();
            peer.release_property(
                "one",
                TARGET,
                json!({"result":[{"did":"one","siid":2,"piid":4,"code":-704}]}),
            )
            .await;
            assert!(matches!(
                rejected.accepted().await,
                Err(CommandError::Rejected(_))
            ));
            let timed = function.begin_curtain(CurtainCommand::Stop).unwrap();
            until(|| peer.count("rpcReq", "one", 0) == 2).await;
            assert_eq!(timed.accepted().await, Err(CommandError::Timeout));
            for _ in 0..30 {
                future::yield_now().await;
            }
            assert_eq!(peer.count("rpcReq", "one", 0), 2);
            assert_eq!(control.cloud.lock().unwrap().numeric_writes.len(), 0);
            assert_eq!(function.snapshot().curtain(), before);
            let last = control.context.diagnostics().devices[0].commands[0]
                .last
                .clone()
                .unwrap();
            assert_eq!(last.result, Some(Err(CommandError::Timeout)));
            assert_eq!(last.actual_path, Some(PathKind::Local));
        })
        .await;
    }));
}

#[test]
fn removing_a_curtain_cancels_the_queued_stop_but_settles_the_sent_target() {
    use crate::device::{CommandError, CurtainCommand};
    block_on(rig().run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(peer(), |peer| async move {
            settled(control).await;
            peer.state.borrow_mut().hold_writes = true;
            let old_device = control
                .context
                .physical(&DeviceKey::new("xiaomi", "one"))
                .unwrap();
            let old = old_device.function("curtain:2").unwrap();
            let sent = old.begin_curtain(CurtainCommand::Target(15.0)).unwrap();
            until(|| peer.count("rpcReq", "one", 0) == 1).await;
            let stale = old.begin_curtain(CurtainCommand::Stop).unwrap();
            control.context.remove("one").unwrap();
            assert!(control.context.physical(old_device.key()).is_none());
            assert!(matches!(
                stale.accepted().await,
                Err(CommandError::Cancelled) | Err(CommandError::Unavailable(_))
            ));
            assert_eq!(peer.count("rpcReq", "one", 0), 1);
            peer.release_property(
                "one",
                TARGET,
                json!({"result":[{"did":"one","siid":2,"piid":4,"code":0}]}),
            )
            .await;
            sent.accepted().await.unwrap();
            assert!(control.context.physical(old_device.key()).is_none());
            assert_eq!(peer.count("rpcReq", "one", 0), 1);
        })
        .await;
    }));
}

#[test]
fn curtain_cloud_failure_and_timeout_do_not_retry_or_infer_motion() {
    use crate::device::{CommandError, CurtainCommand};
    let (rig, listener, cloud) = cloud_rig();
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            settled(&c).await;
            let function = function(&c.context, "one", "curtain:2");
            let before = function.snapshot().curtain();
            c.cloud.lock().unwrap().property_code = -704;
            let rejected = function
                .begin_curtain(CurtainCommand::Target(44.0))
                .unwrap();
            assert!(matches!(
                rejected.accepted().await,
                Err(CommandError::Rejected(_))
            ));
            let (_release, gate) = flume::bounded(1);
            {
                let mut cloud = c.cloud.lock().unwrap();
                cloud.property_code = 0;
                cloud.write_gates.insert("one".into(), gate);
            }
            let timed = function.begin_curtain(CurtainCommand::Stop).unwrap();
            assert_eq!(timed.accepted().await, Err(CommandError::Timeout));
            for _ in 0..30 {
                future::yield_now().await;
            }
            assert_eq!(c.cloud.lock().unwrap().numeric_writes.len(), 2);
            let before = before.unwrap();
            let after = function.snapshot().curtain().unwrap();
            assert_eq!(after.current_position.value, before.current_position.value);
            assert_eq!(after.target_position.value, before.target_position.value);
            assert_eq!(after.status.value, before.status.value);
            let last = c.context.diagnostics().devices[0].commands[0]
                .last
                .clone()
                .unwrap();
            assert_eq!(last.actual_path, Some(PathKind::Cloud));
            assert_eq!(last.result, Some(Err(CommandError::Timeout)));
        })
        .await;
    }));
}
