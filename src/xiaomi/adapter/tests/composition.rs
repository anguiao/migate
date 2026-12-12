//! Independent commands and feedback from one fan light.
use super::*;
use crate::xiaomi::capability::PropertyBinding;

fn fan_light() -> Rig {
    Rig::custom_lights(&[(
        "one",
        "leishi.light.fan01",
        serde_json::from_str(include_str!(
            "../../../../tests/fixtures/miot/leishi-fan01-v1.json"
        ))
        .unwrap(),
    )])
}

fn fan_light_peer(power: bool) -> Rc<Peer> {
    let peer = Rc::new(Peer::default());
    for (siid, piid, value) in [
        (2, 1, json!(power)),
        (2, 2, json!(30)),
        (2, 3, json!(4000)),
        (3, 1, json!(true)),
        (3, 2, json!(1)),
    ] {
        peer.value("one", PropertyBinding { siid, piid }, value);
    }
    peer
}

#[test]
fn terminal_describes_optional_recognition_failure_separately_from_connectivity() {
    block_on(Rig::light("yeelink.light.strip6").run(|c| async move {
        c.announce();
        let peer = Rc::new(Peer::default());
        peer.value("one", PropertyBinding { siid: 2, piid: 1 }, json!(true));
        peer.value("one", PropertyBinding { siid: 2, piid: 2 }, json!(50));
        let control = &c;
        c.peer(peer, |_peer| async move {
            until(|| control.context.active_notification("one") == Some(PathKind::Local)).await;
            let text = control
                .terminal()
                .handle_line("status one")
                .await
                .unwrap()
                .unwrap();
            assert!(
                text.contains("Recognition issue light:2: RGB") && text.contains("range"),
                "{text}"
            );
            assert!(!text.contains("Not connected light:2"), "{text}");
            assert!(text.contains("Notification source: hub"), "{text}");
        })
        .await;
    }));
}

#[test]
fn fan_light_routes_commands_and_feedback_to_their_own_bindings() {
    block_on(fan_light().run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(fan_light_peer(false), |peer| async move {
            let light = function(&control.context, "one", "light:2");
            let fan = function(&control.context, "one", "fan:3");
            until(|| {
                control.context.active_notification("one") == Some(PathKind::Local)
                    && light.snapshot().power() == Some(Power::Off)
                    && fan.snapshot().fan().unwrap().speed.value == Some(1)
            })
            .await;
            let terminal = control.terminal();
            for command in ["on one light:2", "off one fan:3"] {
                assert!(
                    terminal
                        .handle_line(command)
                        .await
                        .unwrap()
                        .unwrap()
                        .contains("command accepted")
                );
            }
            let writes = peer
                .state
                .borrow()
                .seen
                .iter()
                .filter(|(op, _)| op == "rpcReq")
                .map(|(_, value)| {
                    let item = &value["rpc"]["params"][0];
                    (
                        item["siid"].clone(),
                        item["piid"].clone(),
                        item["value"].clone(),
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(
                writes,
                [
                    (json!(2), json!(1), json!(true)),
                    (json!(3), json!(1), json!(false))
                ]
            );
            peer.notify_value(
                "one",
                PropertyBinding { siid: 2, piid: 1 },
                json!(true),
                false,
            );
            peer.notify_value("one", PropertyBinding { siid: 3, piid: 2 }, json!(3), false);
            until(|| {
                light.snapshot().power() == Some(Power::On)
                    && fan.snapshot().fan().unwrap().speed.value == Some(3)
            })
            .await;
            let current = control.publication.current();
            let saved = current
                .configuration
                .device(&DeviceKey::new("xiaomi", "one"))
                .unwrap();
            assert_eq!(saved.functions.len(), 2);
            assert!(saved.functions.iter().all(|f| f.endpoint != saved.endpoint));
            assert_eq!(current.derived.visible_functions(&saved.key).len(), 2);
        })
        .await;
    }));
}

#[test]
fn stopping_the_light_does_not_cancel_the_same_devices_queued_fan_command() {
    block_on(fan_light().run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(fan_light_peer(true), |peer| async move {
            let light = function(&control.context, "one", "light:2");
            let fan = function(&control.context, "one", "fan:3");
            until(|| {
                light
                    .snapshot()
                    .lighting()
                    .unwrap()
                    .brightness_percent
                    .is_some()
                    && fan.snapshot().power() == Some(Power::On)
            })
            .await;
            peer.state.borrow_mut().hold_writes = true;
            let first = light
                .begin_light_action(
                    crate::device::LightTarget::brightness(None, 80.0).unwrap(),
                    false,
                )
                .unwrap();
            let brightness = PropertyBinding { siid: 2, piid: 2 };
            until(|| peer.held_property_index("one", brightness).is_some()).await;
            let second = fan
                .begin_fan(crate::device::FanCommand::Power(false))
                .unwrap();
            light
                .stop_light(crate::device::LightDimension::Brightness)
                .unwrap();
            assert_eq!(
                first.ended().await.unwrap_err(),
                crate::device::CommandError::Stopped
            );
            peer.release_property(
                "one",
                brightness,
                json!({"result":[{"did":"one","siid":2,"piid":2,"code":0}]}),
            )
            .await;
            peer.release_property(
                "one",
                PropertyBinding { siid: 3, piid: 1 },
                accepted("one", 3, 0),
            )
            .await;
            second.accepted().await.unwrap();
        })
        .await;
    }));
}

#[test]
fn a_fan_light_can_be_renamed_without_rebuilding_source_or_matter() {
    block_on(fan_light().run(|c| async move {
        c.announce();
        let peer = fan_light_peer(false);
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                let directory = control.context.directory.borrow();
                let work = directory.devices["one"].work.as_ref().unwrap();
                work.function_observer("light:2").is_some()
                    && work.function_observer("fan:3").is_some()
            })
            .await;
            let key = DeviceKey::new("xiaomi", "one");
            let physical = control.context.physical(&key).unwrap();
            let before = control.publication.current();
            let old = before.configuration.device(&key).unwrap().clone();
            let subscriptions = peer
                .state
                .borrow()
                .seen
                .iter()
                .filter(|(op, _)| op == "subscribe")
                .count();
            control
                .cloud
                .lock()
                .unwrap()
                .names
                .insert("one".into(), "Bedroom fan light".into());
            control.context.request_sync();
            until(|| {
                control.publication.current().configuration.descriptions[0]
                    .name
                    .as_deref()
                    == Some("Bedroom fan light")
            })
            .await;
            let current = control.publication.current();
            let new = current.configuration.device(&key).unwrap();
            assert!(physical.same_instance(&control.context.physical(&key).unwrap()));
            assert_eq!(new.functions, old.functions);
            assert_eq!(new.configuration_version, old.configuration_version);
            assert_eq!(
                current.configuration.root_version,
                before.configuration.root_version
            );
            assert_eq!(
                new.native.as_ref().unwrap().device().recognition().core(),
                ["light:2"]
            );
            assert_eq!(
                peer.state
                    .borrow()
                    .seen
                    .iter()
                    .filter(|(op, _)| op == "subscribe")
                    .count(),
                subscriptions
            );
        })
        .await;
    }));
}

#[test]
fn another_functions_ready_notification_does_not_suppress_fan_feedback() {
    use crate::device::FanCommand;
    block_on(fan_light().run(|c| async move {
        c.announce();
        let peer = fan_light_peer(false);
        peer.state
            .borrow_mut()
            .sub_reject
            .insert(("one".into(), 3, 2));
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                control.context.directory.borrow().devices["one"]
                    .work
                    .is_some()
            })
            .await;
            let work = control.context.directory.borrow().devices["one"]
                .work
                .clone()
                .unwrap();
            until(|| {
                control.context.active_notification("one") == Some(PathKind::Local)
                    && work.function_observer("light:2").is_some()
                    && work.function_subscription_problem("fan:3").is_some()
                    && [
                        PropertyBinding { siid: 3, piid: 1 },
                        PropertyBinding { siid: 3, piid: 2 },
                    ]
                    .iter()
                    .all(|binding| !work.refresh.borrow().contains("fan:3", *binding))
            })
            .await;
            assert!(work.function_observer("fan:3").is_none());
            let before = peer.count("get", "one", 3);
            function(&control.context, "one", "fan:3")
                .begin_fan(FanCommand::Power(false))
                .unwrap()
                .accepted()
                .await
                .unwrap();
            until(|| peer.count("get", "one", 3) == before + 2).await;
            assert_eq!(peer.count("get", "one", 3), before + 2);
        })
        .await;
    }));
}
