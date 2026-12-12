use super::*;
use crate::device::{CommandError, FanCommand};

#[test]
fn removing_a_fan_cancels_queued_swing_and_prevents_the_next_speed_step() {
    block_on(rig().run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(peer(), |peer| async move {
            until(|| {
                fan(control).power.value == Some(true)
                    && fan(control).speed.value == Some(40)
                    && work(control).fan_mode_observation("fan:2").value == Some(1)
                    && work(control).function_observer("fan:2").is_some()
            })
            .await;
            let key = DeviceKey::new("xiaomi", "one");
            let old_device = control.context.physical(&key).unwrap();
            let old = old_device.function("fan:2").unwrap();
            peer.state.borrow_mut().hold_writes = true;
            let sent = old.begin_fan(FanCommand::Speed(60)).unwrap();
            until(|| peer.count("rpcReq", "one", 0) == 1).await;
            let queued = old.begin_fan(FanCommand::Swing(true)).unwrap();
            control.context.remove("one").unwrap();
            assert!(control.context.physical(&key).is_none());
            assert!(matches!(
                queued.accepted().await,
                Err(CommandError::Cancelled) | Err(CommandError::Unavailable(_))
            ));
            assert_eq!(peer.count("rpcReq", "one", 0), 1);
            peer.release_property(
                "one",
                MODE,
                json!({"result":[{"did":"one","siid":2,"piid":3,"code":0}]}),
            )
            .await;
            assert!(matches!(
                sent.accepted().await,
                Err(CommandError::Cancelled) | Err(CommandError::Unavailable(_))
            ));
            assert!(control.context.physical(&key).is_none());
            assert_eq!(peer.count("rpcReq", "one", 0), 1);
        })
        .await;
    }));
}
