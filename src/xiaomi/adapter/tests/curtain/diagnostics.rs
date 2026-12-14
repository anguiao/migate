use super::*;

#[test]
fn management_lists_each_curtain_value_source_and_subscription() {
    block_on(rig().run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(peer(), |peer| async move {
            until(|| {
                curtain(control).current_position.value == Some(37)
                    && curtain(control).target_position.value == Some(80)
                    && curtain(control).status.value == Some(CurtainMotion::Opening)
                    && work(control).function_observer("curtain:2").is_some()
            })
            .await;
            peer.notify_value_at("one", CURRENT, json!(38), Some(201), false);
            until(|| curtain(control).current_position.source_time == Some(201)).await;
            let details = control.show("one").await;
            let FunctionState::Curtain { curtain: current } = &details.functions[0].state else {
                panic!()
            };
            assert_eq!(current, &curtain(control));
            assert_eq!(current.current_position.value, Some(38));
            assert!(
                current.current_position.received_at.is_some()
                    && current.target_position.received_at.is_some()
                    && current.status.received_at.is_some()
            );
            let communication = details.communication.unwrap().status;
            for binding in [CURRENT, TARGET, STATUS] {
                let property = communication.functions[0]
                    .properties
                    .iter()
                    .find(|p| p.binding == binding)
                    .unwrap();
                assert_eq!(property.observation_source, Some(PathKind::Local));
                assert!(
                    property
                        .subscriptions
                        .iter()
                        .any(|s| s.source == PathKind::Local && s.ready)
                );
            }
            for on in [true, false] {
                assert!(matches!(
                    control.power("one", "curtain:2", on).await,
                    Err(DeviceError::Selection(SelectionError::Unsupported { .. }))
                ));
            }
            assert_eq!(peer.count("rpcReq", "one", 0), 0);
        })
        .await;
    }));
}

#[test]
fn curtain_unknown_and_individual_read_failure_are_visible_and_clear_on_recovery() {
    block_on(rig().run(|c| async move {
        c.announce();
        let peer = peer();
        peer.state
            .borrow_mut()
            .read_fail
            .insert(("one".into(), 2, 4));
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                curtain(control).current_position.value == Some(37)
                    && curtain(control).status.value == Some(CurtainMotion::Opening)
                    && work(control)
                        .refresh
                        .borrow()
                        .property_problem("curtain:2", TARGET)
                        .is_some()
            })
            .await;
            assert_eq!(curtain(control).target_position.value, None);
            let details = control.show("one").await;
            let FunctionState::Curtain { curtain: current } = &details.functions[0].state else {
                panic!()
            };
            assert_eq!(current.target_position.value, None);
            assert_eq!(current.target_position.received_at, None);
            assert_eq!(current.target_position.source_time, None);
            let communication = details.communication.unwrap().status;
            let target = communication.functions[0]
                .properties
                .iter()
                .find(|p| p.binding == TARGET)
                .unwrap();
            assert_eq!(target.observation_source, None);
            assert!(
                target
                    .read_problem
                    .as_ref()
                    .unwrap()
                    .contains("one read 2.4")
            );
            peer.state.borrow_mut().read_fail.clear();
            work(control).refresh_property("curtain:2", TARGET);
            until(|| {
                curtain(control).target_position.value == Some(80)
                    && work(control)
                        .refresh
                        .borrow()
                        .property_problem("curtain:2", TARGET)
                        .is_none()
            })
            .await;
        })
        .await;
    }));
}
