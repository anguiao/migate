use super::*;
use crate::device::{CommandError, FanCommand};
use futures_lite::future::poll_once;

fn writes(peer: &Peer) -> Vec<(Value, Value, Value)> {
    peer.state
        .borrow()
        .seen
        .iter()
        .filter(|(op, value)| op == "rpcReq" && value["did"] == "one")
        .map(|(_, value)| {
            let items = value["rpc"]["params"].as_array().unwrap();
            assert_eq!(items.len(), 1);
            (
                items[0]["siid"].clone(),
                items[0]["piid"].clone(),
                items[0]["value"].clone(),
            )
        })
        .collect()
}

async fn accept(peer: &Peer, binding: PropertyBinding) {
    peer.release_property(
        "one",
        binding,
        json!({"result":[{"did":"one","siid":binding.siid,"piid":binding.piid,"code":0}]}),
    )
    .await;
}

#[test]
fn local_speed_waits_for_each_receipt_and_keeps_observations_unchanged() {
    block_on(rig().run(|c| async move {
        c.announce();
        let peer = peer();
        peer.value("one", POWER, json!(false));
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                fan(control).power.value == Some(false)
                    && fan(control).speed.value == Some(40)
                    && work(control).fan_mode_observation("fan:2").value == Some(1)
                    && fan(control).swing.value == Some(false)
                    && [POWER, MODE, SPEED, SWING]
                        .iter()
                        .all(|binding| !work(control).refresh.borrow().contains("fan:2", *binding))
            })
            .await;
            let function = function(&control.context, "one", "fan:2");
            let before = function.snapshot();
            peer.state.borrow_mut().hold_writes = true;
            let action = function.begin_fan(FanCommand::Speed(40)).unwrap();
            until(|| writes(&peer).len() == 1).await;
            assert_eq!(writes(&peer), vec![(json!(2), json!(1), json!(true))]);
            assert!(poll_once(action.accepted()).await.is_none());
            accept(&peer, POWER).await;
            until(|| writes(&peer).len() == 2).await;
            assert_eq!(writes(&peer)[1], (json!(2), json!(3), json!(0)));
            assert!(poll_once(action.accepted()).await.is_none());
            accept(&peer, MODE).await;
            until(|| writes(&peer).len() == 3).await;
            assert_eq!(writes(&peer)[2], (json!(8), json!(1), json!(40)));
            assert!(poll_once(action.accepted()).await.is_none());
            accept(&peer, SPEED).await;
            action.accepted().await.unwrap();
            assert_eq!(function.snapshot(), before);
        })
        .await;
    }));
}

#[test]
fn off_waits_for_sent_step_and_new_speed_reopens_after_stale_on() {
    block_on(rig().run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(peer(), |peer| async move {
            until(|| {
                fan(control).power.value == Some(true)
                    && fan(control).speed.value == Some(40)
                    && fan(control).swing.value == Some(false)
                    && work(control).function_observer("fan:2").is_some()
            })
            .await;
            let function = function(&control.context, "one", "fan:2");
            let before = function.snapshot();
            peer.state.borrow_mut().hold_writes = true;
            let old = function.begin_fan(FanCommand::Speed(40)).unwrap();
            until(|| writes(&peer).len() == 1).await;
            assert_eq!(writes(&peer)[0], (json!(2), json!(3), json!(0)));
            let pending = function.begin_fan(FanCommand::Speed(50)).unwrap();
            let swing = function.begin_fan(FanCommand::Swing(true)).unwrap();
            let replaced = function.begin_fan(FanCommand::Speed(60)).unwrap();
            let latest = function.begin_fan(FanCommand::Speed(70)).unwrap();
            assert_eq!(replaced.accepted().await, Err(CommandError::Superseded));
            let off = function.begin_fan(FanCommand::Power(false)).unwrap();
            assert_eq!(pending.accepted().await, Err(CommandError::Superseded));
            assert_eq!(latest.accepted().await, Err(CommandError::Superseded));
            assert_eq!(old.accepted().await, Err(CommandError::Superseded));
            let after = function.begin_fan(FanCommand::Speed(80)).unwrap();
            for _ in 0..30 {
                future::yield_now().await;
            }
            assert_eq!(writes(&peer).len(), 1);
            let details = control.show("one").await;
            assert_eq!(
                details.functions[0].pending,
                [
                    FanCommand::Swing(true),
                    FanCommand::Power(false),
                    FanCommand::Speed(80)
                ]
                .map(Intent::Fan)
            );
            accept(&peer, MODE).await;
            until(|| writes(&peer).len() == 2).await;
            assert_eq!(writes(&peer)[1], (json!(2), json!(4), json!(true)));
            accept(&peer, SWING).await;
            swing.accepted().await.unwrap();
            until(|| writes(&peer).len() == 3).await;
            assert_eq!(writes(&peer)[2], (json!(2), json!(1), json!(false)));
            accept(&peer, POWER).await;
            off.accepted().await.unwrap();
            until(|| writes(&peer).len() == 4).await;
            assert_eq!(writes(&peer)[3], (json!(2), json!(1), json!(true)));
            accept(&peer, POWER).await;
            until(|| writes(&peer).len() == 5).await;
            accept(&peer, MODE).await;
            until(|| writes(&peer).len() == 6).await;
            accept(&peer, SPEED).await;
            after.accepted().await.unwrap();
            assert_eq!(function.snapshot(), before);
            let communication = control.show("one").await.communication.unwrap();
            let last = communication.commands[0].last.as_ref().unwrap();
            assert_eq!(last.target, Intent::Fan(FanCommand::Speed(80)));
            assert_eq!(last.actual_path, Some(PathKind::Local));
            assert_eq!(last.result, Some(Ok(())));
            assert_eq!(
                last.properties
                    .iter()
                    .map(|p| (p.binding, p.value.clone(), p.path))
                    .collect::<Vec<_>>(),
                [(POWER, json!(true)), (MODE, json!(0)), (SPEED, json!(80))]
                    .map(|(binding, value)| (binding, value, Some(PathKind::Local)))
            );
        })
        .await;
    }));
}

#[test]
fn external_notification_does_not_interrupt_started_speed() {
    block_on(rig().run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(peer(), |peer| async move {
            until(|| {
                fan(control).power.value == Some(true)
                    && fan(control).speed.value == Some(40)
                    && work(control).function_observer("fan:2").is_some()
            })
            .await;
            let function = function(&control.context, "one", "fan:2");
            peer.state.borrow_mut().hold_writes = true;
            let action = function.begin_fan(FanCommand::Speed(55)).unwrap();
            until(|| writes(&peer).len() == 1).await;
            peer.notify_value_at("one", POWER, json!(false), Some(900), false);
            until(|| fan(control).power.value == Some(false)).await;
            assert!(poll_once(action.accepted()).await.is_none());
            accept(&peer, MODE).await;
            until(|| writes(&peer).len() == 2).await;
            assert_eq!(writes(&peer)[1], (json!(8), json!(1), json!(55)));
            accept(&peer, SPEED).await;
            action.accepted().await.unwrap();
            assert_eq!(fan(control).power.value, Some(false));
            assert_eq!(fan(control).speed.value, Some(40));
        })
        .await;
    }));
}

#[test]
fn management_power_zero_speed_and_swing_write_only_their_own_properties() {
    block_on(rig().run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(peer(), |peer| async move {
            until(|| {
                fan(control).power.value == Some(true)
                    && fan(control).speed.value == Some(40)
                    && work(control).fan_mode_observation("fan:2").value == Some(1)
                    && fan(control).swing.value == Some(false)
            })
            .await;
            let function = function(&control.context, "one", "fan:2");
            let before = function.snapshot().fan();
            for on in [false, true] {
                control.assert_power("one", "fan:2", on).await;
            }
            function
                .begin_fan(FanCommand::Swing(true))
                .unwrap()
                .accepted()
                .await
                .unwrap();
            function
                .begin_fan(FanCommand::Speed(0))
                .unwrap()
                .accepted()
                .await
                .unwrap();
            assert_eq!(
                writes(&peer),
                vec![
                    (json!(2), json!(1), json!(false)),
                    (json!(2), json!(1), json!(true)),
                    (json!(2), json!(4), json!(true)),
                    (json!(2), json!(1), json!(false)),
                ]
            );
            assert_eq!(function.snapshot().fan(), before);
        })
        .await;
    }));
}

#[test]
fn off_waits_for_the_old_step_timeout_and_ignores_its_late_receipt() {
    let rig = rig();
    rig.network.use_short_gateway_request_timeout();
    block_on(rig.run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(peer(), |peer| async move {
            until(|| {
                fan(control).power.value == Some(true)
                    && fan(control).speed.value == Some(40)
                    && work(control).function_observer("fan:2").is_some()
            })
            .await;
            peer.state.borrow_mut().hold_writes = true;
            let function = function(&control.context, "one", "fan:2");
            let old = function.begin_fan(FanCommand::Speed(55)).unwrap();
            until(|| writes(&peer).len() == 1).await;
            let off = function.begin_fan(FanCommand::Power(false)).unwrap();
            assert_eq!(old.accepted().await, Err(CommandError::Superseded));
            for _ in 0..30 {
                future::yield_now().await;
            }
            assert_eq!(writes(&peer).len(), 1);
            until(|| writes(&peer).len() == 2).await;
            assert_eq!(writes(&peer)[1], (json!(2), json!(1), json!(false)));
            accept(&peer, MODE).await;
            accept(&peer, POWER).await;
            off.accepted().await.unwrap();
            assert_eq!(writes(&peer).len(), 2);
        })
        .await;
    }));
}

#[test]
fn generic_fan_writes_real_discrete_codes_and_observes_actual_speed() {
    let instance = json!({
        "type": "urn:miot-spec-v2:device:fan:0000A005:example-fan:1",
        "services": [{
            "iid": 2,
            "type": "urn:miot-spec-v2:service:fan:00007808:example-fan:1",
            "properties": [
                {"iid": 1, "type": "urn:miot-spec-v2:property:on:00000006:example-fan:1", "format": "bool", "access": ["read", "write", "notify"]},
                {"iid": 2, "type": "urn:miot-spec-v2:property:fan-level:00000016:example-fan:1", "format": "uint8", "access": ["read", "write", "notify"], "value-list": [
                    {"value": 42, "description": "Level3"},
                    {"value": 0, "description": "Level1"},
                    {"value": 7, "description": "Level2"}
                ]}
            ]
        }]
    });
    let rig = Rig::custom_lights(&[("one", "example.fan.model", instance)]);
    let speed = PropertyBinding { siid: 2, piid: 2 };
    let peer = Rc::new(Peer::default());
    peer.value("one", POWER, json!(true));
    peer.value("one", speed, json!(7));
    block_on(rig.run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                fan(control).power.value == Some(true)
                    && fan(control).speed.value == Some(2)
                    && work(control).function_observer("fan:2").is_some()
            })
            .await;
            let function = function(&control.context, "one", "fan:2");
            peer.state.borrow_mut().hold_writes = true;
            let action = function.begin_fan(FanCommand::Speed(1)).unwrap();
            until(|| writes(&peer).len() == 1).await;
            assert_eq!(writes(&peer)[0], (json!(2), json!(2), json!(0)));
            accept(&peer, speed).await;
            action.accepted().await.unwrap();
            assert_eq!(fan(control).speed.value, Some(2));
            peer.notify_value_at("one", speed, json!(0), Some(123), false);
            until(|| fan(control).speed.value == Some(1)).await;
            let action = function.begin_fan(FanCommand::Speed(3)).unwrap();
            until(|| writes(&peer).len() == 2).await;
            assert_eq!(writes(&peer)[1], (json!(2), json!(2), json!(42)));
            accept(&peer, speed).await;
            action.accepted().await.unwrap();
            assert_eq!(fan(control).speed.value, Some(1));
            peer.notify_value_at("one", speed, json!(42), Some(124), false);
            until(|| fan(control).speed.value == Some(3)).await;
            let action = function.begin_fan(FanCommand::Speed(0)).unwrap();
            until(|| writes(&peer).len() == 3).await;
            assert_eq!(writes(&peer)[2], (json!(2), json!(1), json!(false)));
            accept(&peer, POWER).await;
            action.accepted().await.unwrap();
        })
        .await;
    }));
}

#[test]
fn cloud_speed_waits_for_each_single_property_receipt() {
    let (rig, listener, cloud) = cloud_rig();
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            until(|| {
                fan(&c).power.value == Some(false)
                    && fan(&c).speed.value == Some(40)
                    && work(&c).fan_mode_observation("fan:2").value == Some(1)
                    && fan(&c).swing.value == Some(false)
                    && [POWER, MODE, SPEED, SWING]
                        .iter()
                        .all(|binding| !work(&c).refresh.borrow().contains("fan:2", *binding))
            })
            .await;
            let function = function(&c.context, "one", "fan:2");
            let before = function.snapshot();
            let (release, gate) = flume::bounded(1);
            c.cloud
                .lock()
                .unwrap()
                .write_gates
                .insert("one".into(), gate);
            let action = function.begin_fan(FanCommand::Speed(40)).unwrap();
            until(|| {
                let cloud = c.cloud.lock().unwrap();
                !cloud.numeric_writes.is_empty() || !cloud.property_writes.is_empty()
            })
            .await;
            assert_eq!(c.cloud.lock().unwrap().numeric_writes.len(), 1);
            assert!(poll_once(action.accepted()).await.is_none());
            release.send(()).unwrap();
            until(|| c.cloud.lock().unwrap().numeric_writes.len() == 2).await;
            assert!(poll_once(action.accepted()).await.is_none());
            release.send(()).unwrap();
            until(|| c.cloud.lock().unwrap().numeric_writes.len() == 3).await;
            assert!(poll_once(action.accepted()).await.is_none());
            release.send(()).unwrap();
            action.accepted().await.unwrap();
            let cloud = c.cloud.lock().unwrap();
            let actual = cloud
                .numeric_writes
                .iter()
                .map(|(items, _)| {
                    assert_eq!(items.len(), 1);
                    (
                        items[0]["siid"].clone(),
                        items[0]["piid"].clone(),
                        items[0]["value"].clone(),
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(
                actual,
                vec![
                    (json!(2), json!(1), json!(true)),
                    (json!(2), json!(3), json!(0)),
                    (json!(8), json!(1), json!(40))
                ]
            );
            assert_eq!(function.snapshot(), before);
        })
        .await;
    }));
}
