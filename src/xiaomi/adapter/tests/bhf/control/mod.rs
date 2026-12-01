use super::*;

mod fan_power;

fn fan_speed_snapshot(
    function: &crate::device::Function,
) -> (Option<u8>, Option<i64>, Option<i64>) {
    let speed = function.snapshot().fan().unwrap().speed;
    (speed.value, speed.source_time, speed.received_at)
}

#[test]
fn cloud_low_speed_uses_the_real_action_while_high_and_off_write_only_the_boolean() {
    let (rig, listener, cloud) = rig();
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            let blow = function(&c, BLOW);
            eventually(|| {
                blow.snapshot()
                    .fan()
                    .is_some_and(|fan| fan.power.value == Some(true))
            })
            .await;

            blow.begin_fan(FanCommand::Speed(1))
                .unwrap()
                .accepted()
                .await
                .unwrap();
            eventually(|| c.cloud.lock().unwrap().action_requests.len() == 1).await;
            assert_eq!(
                c.cloud.lock().unwrap().action_requests[0],
                (DID.to_owned(), 4, 4, json!([]))
            );
            assert!(
                c.cloud
                    .lock()
                    .unwrap()
                    .numeric_writes
                    .iter()
                    .all(|(items, _)| items
                        .iter()
                        .all(|item| item["siid"] != json!(3) || item["piid"] != json!(2))),
                "low speed must not pre-power the fan or write the power property"
            );
            let status = c.context.diagnostics();
            let device = status
                .devices
                .iter()
                .find(|device| device.did == DID)
                .unwrap();
            let command = device
                .commands
                .iter()
                .find(|channel| channel.channel == BLOW)
                .unwrap();
            let text = command.last.as_ref().unwrap().properties_text();
            assert!(text.contains("low-speed cloud action 4.4"), "{text}");
            assert!(!text.contains("3.2=null"), "{text}");

            let ventilation = function(&c, VENTILATION);
            ventilation
                .begin_fan(FanCommand::Speed(1))
                .unwrap()
                .accepted()
                .await
                .unwrap();
            eventually(|| c.cloud.lock().unwrap().action_requests.len() == 2).await;
            assert_eq!(
                c.cloud.lock().unwrap().action_requests[1],
                (DID.to_owned(), 4, 5, json!([]))
            );

            // The boolean is already true, but a high command is still a real
            // change request and must not be deduplicated by the cached value.
            blow.begin_fan(FanCommand::Speed(2))
                .unwrap()
                .accepted()
                .await
                .unwrap();
            eventually(|| {
                c.cloud
                    .lock()
                    .unwrap()
                    .numeric_writes
                    .iter()
                    .any(|(items, _)| {
                        items.iter().any(|item| {
                            item["siid"] == json!(3)
                                && item["piid"] == json!(2)
                                && item["value"] == json!(true)
                        })
                    })
            })
            .await;
            assert_eq!(c.cloud.lock().unwrap().action_requests.len(), 2);

            blow.begin_fan(FanCommand::Power(false))
                .unwrap()
                .accepted()
                .await
                .unwrap();
            eventually(|| {
                c.cloud
                    .lock()
                    .unwrap()
                    .numeric_writes
                    .iter()
                    .any(|(items, _)| {
                        items.iter().any(|item| {
                            item["siid"] == json!(3)
                                && item["piid"] == json!(2)
                                && item["value"] == json!(false)
                        })
                    })
            })
            .await;
            assert_eq!(c.cloud.lock().unwrap().action_requests.len(), 2);
        })
        .await;
    }));
}

#[test]
fn accepted_heater_write_refreshes_related_standard_inputs_and_the_shared_group() {
    let (rig, listener, cloud) = rig();
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            let heater = function(&c, HEATER);
            eventually(|| {
                heater
                    .snapshot()
                    .heater()
                    .is_some_and(|heater| heater.power.value == Some(false))
            })
            .await;

            eventually(|| !c.cloud.lock().unwrap().rpc_reads.is_empty()).await;
            c.clock
                .automatic
                .store(false, std::sync::atomic::Ordering::Relaxed);
            eventually(|| {
                let device = work(&c);
                let refresh = device.refresh.borrow();
                refresh.snapshot().inflight.is_empty()
            })
            .await;
            let shared_before = c.cloud.lock().unwrap().rpc_reads.len();
            let batches_before = c.cloud.lock().unwrap().read_batches.len();
            heater
                .begin_heater(HeaterCommand::Mode(HeaterMode::Heat))
                .unwrap()
                .accepted()
                .await
                .unwrap();

            assert!(
                has_shared_demand(&c),
                "an accepted related write must queue the shared group"
            );
            for _ in 0..10 {
                c.clock.advance(Duration::from_secs(1));
                let done = future::or(
                    async {
                        async_io::Timer::after(Duration::from_millis(250)).await;
                        false
                    },
                    async {
                        until(|| c.cloud.lock().unwrap().rpc_reads.len() > shared_before).await;
                        true
                    },
                )
                .await;
                if done {
                    break;
                }
            }
            assert!(
                c.cloud.lock().unwrap().rpc_reads.len() > shared_before,
                "related shared feedback read was not requested"
            );
            let related = [BLOW_POWER, VENTILATION_POWER, MODE];
            for _ in 0..10 {
                let ready = {
                    let cloud = c.cloud.lock().unwrap();
                    let batches = &cloud.read_batches[batches_before..];
                    related.iter().all(|binding| {
                        batches.iter().any(|batch| {
                            batch
                                .iter()
                                .any(|read| read.1 == binding.siid && read.2 == binding.piid)
                        })
                    })
                };
                if ready {
                    break;
                }
                c.clock.advance(Duration::from_secs(1));
                async_io::Timer::after(Duration::from_millis(200)).await;
            }
            let batches = c.cloud.lock().unwrap().read_batches[batches_before..].to_vec();
            for binding in related {
                assert!(
                    batches.iter().any(|batch| batch
                        .iter()
                        .any(|read| { read.1 == binding.siid && read.2 == binding.piid })),
                    "missing related read {binding:?}: {batches:?}"
                );
            }
        })
        .await;
    }));
}

#[test]
fn a_rejected_property_write_without_an_accepted_step_does_not_start_related_reads() {
    let (rig, listener, cloud) = rig();
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            let heater = function(&c, HEATER);
            eventually(|| {
                heater
                    .snapshot()
                    .heater()
                    .is_some_and(|heater| heater.power.value == Some(false))
            })
            .await;
            quiesce(&c).await;
            flush_all_polls(&c).await;
            assert!(!has_shared_demand(&c));
            let (release, gate) = flume::bounded(1);
            c.cloud.lock().unwrap().rpc_gate = Some(gate);
            c.cloud
                .lock()
                .unwrap()
                .property_codes
                .insert((DID.into(), 3, 3), -704);
            assert!(matches!(
                heater
                    .begin_heater(HeaterCommand::Power(true))
                    .unwrap()
                    .accepted()
                    .await,
                Err(crate::device::CommandError::Rejected(_))
            ));

            assert!(
                !has_shared_demand(&c),
                "a rejected-only property write must not verify the shared group"
            );
            c.cloud.lock().unwrap().rpc_gate = None;
            drop(release);
        })
        .await;
    }));
}

#[test]
fn low_speed_never_uses_the_hub_even_when_its_standard_properties_are_ready() {
    let (rig, listener, cloud) = rig();
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            c.announce();
            let control = &c;
            c.peer(standard_peer(), |peer| async move {
                let blow = function(control, BLOW);
                eventually(|| {
                    work(control).function_observer(BLOW).is_some()
                        && blow
                            .snapshot()
                            .fan()
                            .is_some_and(|fan| fan.power.value == Some(true))
                })
                .await;
                blow.begin_fan(FanCommand::Speed(1))
                    .unwrap()
                    .accepted()
                    .await
                    .unwrap();
                eventually(|| control.cloud.lock().unwrap().action_requests.len() == 1).await;
                assert_eq!(
                    control.cloud.lock().unwrap().action_requests[0],
                    (DID.to_owned(), 4, 4, json!([]))
                );
                assert!(
                    peer.state.borrow().seen.iter().all(|(operation, value)| {
                        operation != "rpcReq"
                            || value["rpc"]["params"][0]["siid"] != json!(3)
                            || value["rpc"]["params"][0]["piid"] != json!(2)
                    }),
                    "the hub must not receive a low-speed power write"
                );
            })
            .await;
        })
        .await;
    }));
}

#[test]
fn temperature_write_refreshes_only_target_and_current_temperature() {
    let (rig, listener, cloud) = rig();
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            c.announce();
            let control = &c;
            c.peer(standard_peer(), |peer| async move {
                let heater = function(control, HEATER);
                eventually(|| {
                    work(control).function_observer(HEATER).is_some()
                        && heater
                            .snapshot()
                            .heater()
                            .is_some_and(|heater| heater.power.value == Some(false))
                        && !control.cloud.lock().unwrap().rpc_reads.is_empty()
                })
                .await;
                quiesce(control).await;
                flush_all_polls(control).await;
                let seen = peer.state.borrow().seen.len();
                let (release, gate) = flume::bounded(1);
                control.cloud.lock().unwrap().rpc_gate = Some(gate);

                heater
                    .begin_heater(HeaterCommand::Temperature(30))
                    .unwrap()
                    .accepted()
                    .await
                    .unwrap();
                run_read_rounds_until(&control.clock, || {
                    hub_reads(&peer, seen).contains(&related_read(TARGET))
                })
                .await;
                let reads = hub_reads(&peer, seen);
                let waiting = work(control).refresh.borrow().snapshot();
                assert!(
                    waiting
                        .pending
                        .iter()
                        .filter_map(|r| r.input.property())
                        .all(|p| p == TARGET)
                );
                assert!(
                    waiting
                        .inflight
                        .iter()
                        .filter_map(|(_, input)| input.property())
                        .all(|p| p == TARGET)
                );
                assert!(reads.contains(&related_read(TARGET)), "{reads:?}");
                for binding in [HEATING, BLOW_POWER, VENTILATION_POWER, MODE, HEAT_LEVEL] {
                    assert!(
                        !reads.contains(&related_read(binding)),
                        "temperature write refreshed unrelated {binding:?}: {reads:?}"
                    );
                }
                assert!(has_shared_demand(control));
                control.cloud.lock().unwrap().rpc_gate = None;
                drop(release);
            })
            .await;
        })
        .await;
    }));
}

#[test]
fn heater_write_refreshes_the_full_related_set() {
    let (rig, listener, cloud) = rig();
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            c.announce();
            let control = &c;
            c.peer(standard_peer(), |peer| async move {
                eventually(|| {
                    work(control).function_observer(HEATER).is_some()
                        && work(control).function_observer(BLOW).is_some()
                        && !control.cloud.lock().unwrap().rpc_reads.is_empty()
                })
                .await;
                quiesce(control).await;
                flush_all_polls(control).await;
                let (release, gate) = flume::bounded(1);
                control.cloud.lock().unwrap().rpc_gate = Some(gate);

                let seen = peer.state.borrow().seen.len();
                function(control, HEATER)
                    .begin_heater(HeaterCommand::Power(true))
                    .unwrap()
                    .accepted()
                    .await
                    .unwrap();
                let expected = [HEATING, TARGET, BLOW_POWER, VENTILATION_POWER, MODE];
                run_read_rounds_until(&control.clock, || {
                    let reads = hub_reads(&peer, seen);
                    expected
                        .iter()
                        .all(|binding| reads.contains(&related_read(*binding)))
                })
                .await;
                let reads = hub_reads(&peer, seen);
                for binding in expected {
                    assert!(
                        reads.contains(&related_read(binding)),
                        "heater write missed {binding:?}: {reads:?}"
                    );
                }
                assert!(has_shared_demand(control));
                control.cloud.lock().unwrap().rpc_gate = None;
                drop(release);
            })
            .await;
        })
        .await;
    }));
}

#[test]
fn light_write_does_not_start_related_reads() {
    let (rig, listener, cloud) = rig();
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            c.announce();
            let control = &c;
            c.peer(standard_peer(), |peer| async move {
                eventually(|| {
                    work(control).function_observer("light:2").is_some()
                        && !control.cloud.lock().unwrap().rpc_reads.is_empty()
                })
                .await;
                quiesce(control).await;
                flush_all_polls(control).await;
                assert!(!has_shared_demand(control));
                let seen = peer.state.borrow().seen.len();
                let shared = control.cloud.lock().unwrap().rpc_reads.len();
                function(control, "light:2")
                    .execute(crate::device::Command::On)
                    .await
                    .unwrap();
                let pending = work(control).refresh.borrow().snapshot();
                assert!(pending.pending.iter().all(|r| r.id == "light:2"));
                assert!(pending.inflight.iter().all(|(id, _)| id == "light:2"));
                let reads = hub_reads(&peer, seen);
                for binding in [HEATING, TARGET, BLOW_POWER, VENTILATION_POWER, MODE] {
                    assert!(
                        !reads.contains(&related_read(binding)),
                        "light write triggered unrelated {binding:?}: {reads:?}"
                    );
                }
                assert!(
                    !has_shared_demand(control),
                    "light write must not request the shared legacy group"
                );
                assert_eq!(control.cloud.lock().unwrap().rpc_reads.len(), shared);
            })
            .await;
        })
        .await;
    }));
}

#[test]
fn an_uncertain_action_refreshes_even_when_notifications_are_ready() {
    let (rig, listener, cloud) = rig();
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            c.announce();
            let control = &c;
            let hub = standard_peer();
            hub.value(DID, BLOW_POWER, json!(false));
            c.peer(hub, |_peer| async move {
                let blow = function(control, BLOW);
                eventually(|| {
                    work(control).function_observer(BLOW).is_some()
                        && blow
                            .snapshot()
                            .fan()
                            .is_some_and(|fan| fan.power.value == Some(false))
                        && !control.cloud.lock().unwrap().rpc_reads.is_empty()
                })
                .await;
                quiesce(control).await;
                flush_all_polls(control).await;
                assert!(!has_shared_demand(control));
                let (release, gate) = flume::bounded(1);
                control.cloud.lock().unwrap().rpc_gate = Some(gate);
                control.cloud.lock().unwrap().action_status = 400;

                let low = blow.begin_fan(FanCommand::Speed(1)).unwrap();
                let on = blow.begin_fan(FanCommand::Power(true)).unwrap();
                let failure = low.accepted().await.unwrap_err();
                assert!(matches!(failure, crate::device::CommandError::SendFailed(_)));
                assert_eq!(on.accepted().await.unwrap_err(), failure);
                assert_eq!(control.cloud.lock().unwrap().action_requests.len(), 1);
                assert!(control.cloud.lock().unwrap().numeric_writes.is_empty());

                assert!(
                    has_shared_demand(control),
                    "uncertain sent control still needs read-only verification with ready notifications"
                );
                control.cloud.lock().unwrap().rpc_gate = None;
                drop(release);
            })
            .await;
        })
        .await;
    }));
}

#[test]
fn sent_low_actions_and_heater_writes_invalidate_earlier_shared_feedback() {
    for low_action in [true, false] {
        let (rig, listener, cloud) = rig();
        let rig = rig.with_stall_timeout(Duration::from_secs(15));
        block_on(rig.run(|c| async move {
            future::or(cloud.run(&listener), async {
                let blow = function(&c, BLOW);
                let ventilation = function(&c, VENTILATION);
                eventually(|| {
                    blow.snapshot()
                        .fan()
                        .is_some_and(|fan| fan.speed.value == Some(2))
                        && ventilation
                            .snapshot()
                            .fan()
                            .is_some_and(|fan| fan.speed.value == Some(1))
                        && !c.cloud.lock().unwrap().rpc_reads.is_empty()
                })
                .await;
                quiesce(&c).await;
                flush_all_polls(&c).await;
                let before_blow = fan_speed_snapshot(&blow);
                let before_ventilation = fan_speed_snapshot(&ventilation);

                let (release_read, read_gate) = flume::bounded(1);
                {
                    let mut state = c.cloud.lock().unwrap();
                    state.rpc_gate = Some(read_gate);
                    state
                        .rpc_results
                        .insert("get_prop".into(), json!(["heat", 32, 26.5]));
                }
                let reads = c.cloud.lock().unwrap().rpc_reads.len();
                c.clock.advance(Duration::from_secs(16));
                eventually(|| c.cloud.lock().unwrap().rpc_reads.len() > reads).await;

                let (release, gate) = flume::bounded(1);
                let mut receipt: std::pin::Pin<Box<dyn std::future::Future<Output = _>>> =
                    if low_action {
                        c.cloud.lock().unwrap().action_gate = Some(gate);
                        let command = blow.begin_fan(FanCommand::Speed(1)).unwrap();
                        Box::pin(async move { command.accepted().await })
                    } else {
                        c.cloud.lock().unwrap().property_gate = Some(gate);
                        let command = function(&c, HEATER)
                            .begin_heater(HeaterCommand::Power(true))
                            .unwrap();
                        Box::pin(async move { command.accepted().await })
                    };
                assert!(
                    futures_lite::future::poll_once(receipt.as_mut())
                        .await
                        .is_none()
                );
                eventually(|| {
                    let state = c.cloud.lock().unwrap();
                    if low_action {
                        !state.action_requests.is_empty()
                    } else {
                        !state.numeric_writes.is_empty()
                    }
                })
                .await;

                c.cloud
                    .lock()
                    .unwrap()
                    .rpc_results
                    .insert("get_prop".into(), json!(["dry", 13, 27.0]));
                c.cloud.lock().unwrap().rpc_gate = None;
                release_read.send(()).unwrap();
                // Barrier: the old flight must finish before comparing complete
                // value/source-time/observation-time tuples for both fans.
                eventually(|| {
                    let device = work(&c);
                    !device
                        .refresh
                        .borrow()
                        .snapshot()
                        .inflight
                        .iter()
                        .any(|(_, input)| {
                            *input == crate::xiaomi::capability::ReadInput::SharedFeedback
                        })
                })
                .await;
                assert_eq!(
                    fan_speed_snapshot(&blow),
                    before_blow,
                    "an earlier shared response must not change the blow tuple after send"
                );
                assert_eq!(
                    fan_speed_snapshot(&ventilation),
                    before_ventilation,
                    "an earlier shared response must not change the ventilation tuple after send"
                );

                release.send(()).unwrap();
                receipt.await.unwrap();
                run_read_rounds_until(&c.clock, || {
                    blow.snapshot()
                        .fan()
                        .is_some_and(|fan| fan.speed.value == Some(1))
                        && ventilation
                            .snapshot()
                            .fan()
                            .is_some_and(|fan| fan.speed.value == Some(2))
                })
                .await;
            })
            .await;
        }));
    }
}
