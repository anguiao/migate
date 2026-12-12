use super::*;
use crate::device::{
    AirConditionerCommand as Command, AirConditionerFanSpeed as Speed, AirConditionerMode as Mode,
    AirConditionerTarget, AirConditionerValue, CommandError,
};
use crate::xiaomi::adapter::PathKind;

pub(super) use super::super::air_conditioner::support::rig;
use super::super::air_conditioner::support::{mcn04_range, mcn04_rig};

fn ready_mcn04(c: &Control) -> crate::device::Function {
    // Select the local source before applying its range and state reports.
    let work = c.context.directory.borrow().devices["one"]
        .work
        .clone()
        .unwrap();
    work.reconcile_state_reads(&c.context.device_routes("one"));
    report(c, 6, mcn04_range(), 1);
    report(c, 7, json!("P0_M0_T24_S1_D1"), 2);
    let function = function(&c.context, "one", "air-conditioner:3");
    assert!(function.air_conditioner_constraints_ready());
    assert_eq!(
        function.snapshot().air_conditioner().unwrap().mode.value,
        Some(Mode::Cool)
    );
    function
}

fn report(c: &Control, piid: u32, value: Value, time: i64) {
    let work = c.context.directory.borrow().devices["one"]
        .work
        .clone()
        .unwrap();
    let ac = work
        .native
        .device()
        .functions()
        .iter()
        .find(|f| f.id() == "air-conditioner:3")
        .unwrap();
    work.observe_mcn04(
        ac,
        crate::xiaomi::capability::PropertyBinding { siid: 8, piid },
        &value,
        Observation {
            source: PathKind::Local,
            source_time: Some(time),
            received_at: time,
        },
        Origin::Read,
    )
    .unwrap();
}

#[test]
fn unsent_step_is_revalidated_after_a_range_change_at_the_transport_boundary() {
    block_on(mcn04_rig().run(|c| async move {
        until(|| c.context.directory.borrow().scope_valid()).await;
        let wire = Rc::new(Wire::default());
        let (_, driver) = local(&c, wire.clone());
        let function = ready_mcn04(&c);
        future::or(
            async {
                driver.run(|_| {}).await.unwrap();
                panic!("driver stopped");
            },
            async {
                let action = function
                    .begin_air_conditioner(Command::Temperature(26))
                    .unwrap();
                until(|| wire.polls.get() > 0).await;
                report(
                    &c,
                    6,
                    json!(
                        json!({"models":[{"mode":0,"temps":[24],"speeds":[1],"directs":[1]}]})
                            .to_string()
                    ),
                    3,
                );
                wire.allow(usize::MAX);
                assert_eq!(action.accepted().await, Err(CommandError::InvalidInState));
                assert!(wire.written.borrow().is_empty());
            },
        )
        .await;
    }));
}

#[test]
fn feedback_after_mode_receipt_restricts_the_next_unsent_step() {
    block_on(mcn04_rig().run(|c| async move {
        until(|| c.context.directory.borrow().scope_valid()).await;
        let wire = Rc::new(Wire::default());
        wire.allow(usize::MAX);
        let (_, driver) = local(&c, wire.clone());
        let function = ready_mcn04(&c);
        future::or(
            async {
                driver.run(|_| {}).await.unwrap();
                panic!("driver stopped");
            },
            async {
                let action = function
                    .begin_air_conditioner(Command::Combined(AirConditionerTarget {
                        mode: Some(Mode::Heat),
                        temperature: Some(24),
                        speed: None,
                        swing: None,
                    }))
                    .unwrap();
                until(|| {
                    let mut frames = crate::xiaomi::mqtt::Frames::default();
                    frames.push(&wire.written.borrow()).unwrap();
                    frames.next_packet().unwrap().is_some()
                })
                .await;
                wire.allow(0);
                let first_bytes = wire.written.borrow().len();
                let polls = wire.polls.get();
                wire.reply(json!({"result":[{"did":"one","siid":3,"piid":2,"code":0}]}));
                until(|| wire.polls.get() > polls).await;
                assert_eq!(
                    function.snapshot().air_conditioner().unwrap().mode.value,
                    Some(Mode::Cool)
                );
                report(&c, 7, json!("P0_M2_T24_S0_D1"), 3);
                wire.allow(usize::MAX);
                assert_eq!(action.accepted().await, Err(CommandError::InvalidInState));
                assert_eq!(wire.written.borrow().len(), first_bytes);
            },
        )
        .await;
    }));
}

#[test]
fn route_switch_reselects_only_an_unsent_air_conditioner_step() {
    for sent in [false, true] {
        let rig = rig();
        rig.cloud.lock().unwrap().online.insert("one".into());
        block_on(rig.run(|c| async move {
            until(|| c.context.directory.borrow().scope_valid()).await;
            let wire = Rc::new(Wire::default());
            if sent {
                wire.allow(1);
            }
            let (handle, driver) = local(&c, wire.clone());
            let function = function(&c.context, "one", "air-conditioner:2");
            function.observe_air_conditioner(AirConditionerValue::Mode(Mode::Cool), Some(1), 1);
            future::or(
                async {
                    driver.run(|_| {}).await.unwrap();
                    panic!("driver stopped");
                },
                async {
                    let action = function
                        .begin_air_conditioner(Command::Speed(Speed::Auto))
                        .unwrap();
                    if sent {
                        until(|| wire.written.borrow().len() == 1).await;
                    } else {
                        until(|| wire.polls.get() > 0).await;
                    }
                    local_device_offline(&c.context, &handle, "one");
                    wire.allow(usize::MAX);
                    if sent {
                        until(|| wire.written.borrow().len() > 1).await;
                        wire.reply(json!({"result":[{"did":"one","siid":2,"piid":1,"code":0}]}));
                    }
                    action.accepted().await.unwrap();
                    let cloud = c.cloud.lock().unwrap();
                    let actual = cloud
                        .numeric_writes
                        .iter()
                        .map(|(items, _)| {
                            (
                                items[0]["siid"].clone(),
                                items[0]["piid"].clone(),
                                items[0]["value"].clone(),
                            )
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(
                        actual,
                        if sent {
                            vec![(json!(3), json!(1), json!(0))]
                        } else {
                            vec![
                                (json!(2), json!(1), json!(true)),
                                (json!(3), json!(1), json!(0)),
                            ]
                        }
                    );
                    if !sent {
                        assert!(wire.written.borrow().is_empty());
                    }
                    drop(cloud);
                    let last = c.context.diagnostics().devices[0].commands[0]
                        .last
                        .clone()
                        .unwrap();
                    assert_eq!(
                        last.properties
                            .iter()
                            .map(|property| property.path.unwrap())
                            .collect::<Vec<_>>(),
                        [
                            if sent {
                                PathKind::Local
                            } else {
                                PathKind::Cloud
                            },
                            PathKind::Cloud
                        ]
                    );
                },
            )
            .await;
        }));
    }
}
