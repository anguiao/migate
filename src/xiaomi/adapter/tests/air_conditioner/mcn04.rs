use super::*;

#[test]
fn mcn04_state_report_updates_valid_fields_atomically_and_preserves_invalid_fields() {
    block_on(mcn04_rig().run(|c| async move {
        c.announce();
        let peer = Rc::new(Peer::default());
        peer.value("one", MCN_STATE, json!("P0_M0_T24_S1_D1"));
        peer.value(
            "one",
            MCN_RANGE,
            json!(
                "{\"models\":[{\"mode\":0,\"temps\":[24,26],\"speeds\":[0,1,2,3],\"directs\":[1]}]}"
            ),
        );
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| mcn04_snapshot(control).power.value == Some(true)).await;
            let function = function(&control.context, "one", MCN_ID);
            let before = function.snapshot().revision;
            peer.notify_value_at(
                "one",
                MCN_STATE,
                json!("P1_M1_T999_S3_D0"),
                Some(777),
                false,
            );
            until(|| mcn04_snapshot(control).mode.value == Some(Mode::Heat)).await;
            let after = function.snapshot();
            assert_eq!(after.revision, before + 1);
            let observed = after.air_conditioner().unwrap();
            assert_eq!(observed.power.value, Some(false));
            assert_eq!(observed.mode.value, Some(Mode::Heat));
            assert_eq!(observed.temperature.value, Some(24));
            assert_eq!(observed.speed.value, Some(Speed::High));
            assert_eq!(observed.swing.value, Some(true));
            assert_eq!(observed.power.source_time, Some(777));
            assert_eq!(observed.speed.source_time, Some(777));
            assert!(
                work(control)
                    .mcn04_problem(MCN_ID, MCN_STATE)
                    .unwrap()
                    .contains("T")
            );
        })
        .await;
    }));
}

#[test]
fn mcn04_range_controls_commands_and_invalid_reports_preserve_last_valid_range() {
    block_on(mcn04_rig().run(|c| async move {
        assert!(
            function(&c.context, "one", MCN_ID)
                .air_conditioner_constraints()
                .is_none()
        );
        c.announce();
        let control = &c;
        c.peer(mcn04_peer(), |peer| async move {
            let function = function(&control.context, "one", MCN_ID);
            until(|| {
                function.air_conditioner_constraints_ready()
                    && mcn04_snapshot(control).mode.value == Some(Mode::Cool)
            })
            .await;
            let constraints = function.air_conditioner_constraints().unwrap();
            assert_eq!(
                constraints.temperatures(Mode::Cool),
                Some([16, 24, 26, 30].as_slice())
            );
            assert_eq!(
                constraints.speeds(Mode::Cool),
                Some([Speed::Auto, Speed::Low, Speed::Medium, Speed::High].as_slice())
            );
            assert_eq!(constraints.temperatures(Mode::Auto), Some([].as_slice()));
            assert_eq!(constraints.speeds(Mode::Dry), Some([Speed::Low].as_slice()));
            let statuses = work(control).subscription_status(MCN_ID);
            for binding in [MCN_STATE, MCN_RANGE] {
                assert!(
                    statuses
                        .iter()
                        .any(|status| status.source == PathKind::Local
                            && status.binding
                                == super::model::SubscriptionBinding::Property(binding)
                            && status.ready)
                );
            }
            for binding in [MCN_POWER, MCN_MODE, MCN_TEMP, MCN_SPEED, MCN_SWING] {
                assert!(
                    !statuses.iter().any(|status| status.binding
                        == super::model::SubscriptionBinding::Property(binding))
                );
            }
            let before = function.snapshot();
            function
                .begin_air_conditioner(Command::Temperature(26))
                .unwrap()
                .accepted()
                .await
                .unwrap();
            assert_eq!(writes(&peer)[0], (json!(3), json!(4), json!(26)));
            assert_eq!(function.snapshot(), before);
            peer.notify_value_at("one", MCN_RANGE, json!("not json"), Some(900), false);
            until(|| work(control).mcn04_problem(MCN_ID, MCN_RANGE).is_some()).await;
            assert_eq!(function.air_conditioner_constraints().unwrap(), constraints);
            assert!(function.air_conditioner_constraints_ready());
            assert!(
                work(control)
                    .mcn04_range(MCN_ID)
                    .unwrap()
                    .contains("directs")
            );
            let details = control.show("one").await;
            let communication = details.communication.unwrap();
            let properties = &communication
                .functions
                .iter()
                .find(|f| f.function == MCN_ID)
                .unwrap()
                .properties;
            use crate::xiaomi::adapter::model::PropertyRole;
            assert!(
                properties
                    .iter()
                    .any(|p| p.binding == MCN_STATE && p.role == PropertyRole::TargetTemperature)
            );
            let range = properties.iter().find(|p| p.binding == MCN_RANGE).unwrap();
            assert_eq!(range.role, PropertyRole::ControlRange);
            assert!(range.source_detail.as_ref().unwrap().contains("directs"));
            peer.notify_value_at("one", MCN_STATE, json!("P0_M2_T24_S1_D1"), Some(901), false);
            until(|| mcn04_snapshot(control).mode.value == Some(Mode::Auto)).await;
            assert_eq!(
                function
                    .begin_air_conditioner(Command::Temperature(24))
                    .unwrap()
                    .accepted()
                    .await,
                Err(CommandError::InvalidInState)
            );
            peer.notify_value_at("one", MCN_STATE, json!("P0_M4_T24_S1_D1"), Some(902), false);
            until(|| mcn04_snapshot(control).mode.value == Some(Mode::Dry)).await;
            assert_eq!(
                function
                    .begin_air_conditioner(Command::Speed(Speed::High))
                    .unwrap()
                    .accepted()
                    .await,
                Err(CommandError::InvalidInState)
            );
            function
                .begin_air_conditioner(Command::Speed(Speed::Low))
                .unwrap()
                .accepted()
                .await
                .unwrap();
        })
        .await;
    }));
}

#[test]
fn mcn04_without_range_allows_power_and_swing_but_not_dependent_commands() {
    block_on(mcn04_rig().run(|c| async move {
        c.announce();
        let peer = mcn04_peer();
        peer.state
            .borrow_mut()
            .read_fail
            .insert(("one".into(), MCN_RANGE.siid, MCN_RANGE.piid));
        let control = &c;
        c.peer(peer, |peer| async move {
            let function = function(&control.context, "one", MCN_ID);
            until(|| {
                mcn04_snapshot(control).mode.value == Some(Mode::Cool)
                    && work(control).function_observer(MCN_ID).is_some()
            })
            .await;
            assert!(!function.air_conditioner_constraints_ready());
            assert_eq!(
                function
                    .begin_air_conditioner(Command::Mode(Mode::Heat))
                    .unwrap()
                    .accepted()
                    .await,
                Err(CommandError::UnknownState)
            );
            function
                .begin_air_conditioner(Command::Power(false))
                .unwrap()
                .accepted()
                .await
                .unwrap();
            function
                .begin_air_conditioner(Command::Swing(true))
                .unwrap()
                .accepted()
                .await
                .unwrap();
            assert_eq!(
                writes(&peer),
                vec![
                    (json!(3), json!(1), json!(false)),
                    (json!(4), json!(4), json!(true))
                ]
            );
        })
        .await;
    }));
}

#[test]
fn mcn04_combined_steps_recheck_new_feedback_after_mode_send() {
    block_on(mcn04_rig().run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(mcn04_peer(), |peer| async move {
            let function = function(&control.context, "one", MCN_ID);
            until(|| {
                function.air_conditioner_constraints_ready()
                    && mcn04_snapshot(control).mode.value == Some(Mode::Cool)
            })
            .await;
            peer.state.borrow_mut().hold_writes = true;
            let action = function
                .begin_air_conditioner(Command::Combined(AirConditionerTarget {
                    mode: Some(Mode::Heat),
                    temperature: Some(24),
                    speed: Some(Speed::High),
                    swing: None,
                }))
                .unwrap();
            until(|| writes(&peer).len() == 1).await;
            assert_eq!(writes(&peer)[0], (json!(3), json!(2), json!(1)));
            peer.notify_value_at("one", MCN_STATE, json!("P0_M2_T24_S1_D1"), Some(60), false);
            until(|| mcn04_snapshot(control).mode.value == Some(Mode::Auto)).await;
            accept(&peer, MCN_MODE).await;
            let result = future::or(action.accepted(), async {
                until(|| writes(&peer).len() > 1).await;
                panic!("sent an invalid combination step")
            })
            .await;
            assert_eq!(result, Err(CommandError::InvalidInState));
            assert_eq!(writes(&peer).len(), 1);
        })
        .await;
    }));
}

#[test]
fn sent_mcn04_temperature_settles_after_mode_or_range_feedback() {
    for change_mode in [true, false] {
        block_on(mcn04_rig().run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(mcn04_peer(), |peer| async move {
            until(|| {
                mcn04_snapshot(control).mode.value == Some(Mode::Cool)
                    && mcn04_snapshot(control).temperature.value == Some(24)
                    && function(&control.context, "one", MCN_ID).air_conditioner_constraints_ready()
                    && work(control).function_observer(MCN_ID).is_some()
            })
            .await;
            let function = function(&control.context, "one", MCN_ID);
            peer.state.borrow_mut().hold_writes = true;
            let action = function
                .begin_air_conditioner(Command::Temperature(26))
                .unwrap();
            until(|| writes(&peer).len() == 1).await;
            assert_eq!(writes(&peer)[0], (json!(3), json!(4), json!(26)));
            if change_mode {
                peer.notify_value_at("one", MCN_STATE, json!("P0_M2_T24_S1_D1"), Some(901), false);
                until(|| mcn04_snapshot(control).mode.value == Some(Mode::Auto)).await;
            } else {
                peer.notify_value_at("one", MCN_RANGE, json!(json!({"models":[{"mode":0,"temps":[24],"speeds":[0,1,2,3],"directs":[1]}]}).to_string()), Some(902), false);
                until(|| function.air_conditioner_constraints().unwrap().temperatures(Mode::Cool) == Some([24].as_slice())).await;
            }
            accept(&peer, MCN_TEMP).await;
            action.accepted().await.unwrap();
            assert_eq!(mcn04_snapshot(control).temperature.value, Some(24));
            assert_eq!(writes(&peer).len(), 1);
        })
        .await;
    }));
    }
}
