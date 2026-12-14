use super::*;
use super::{direct_methods as direct_requests, setup_instance as setup};
use crate::xiaomi::{
    adapter::StepReceipt,
    capability::{ReadInput, SHARED_FEEDBACK_CHANNEL},
};

const TARGET: PropertyBinding = PropertyBinding { siid: 3, piid: 8 };
const MODE: PropertyBinding = PropertyBinding { siid: 3, piid: 1 };

async fn settle(c: &Control) {
    let device = work(c);
    eventually(|| {
        let refresh = device.refresh.borrow();
        let snapshot = refresh.snapshot();
        snapshot.pending.is_empty() && snapshot.inflight.is_empty()
    })
    .await;
    c.clock.automatic.store(false, Ordering::Relaxed);
}

#[test]
fn direct_low_speed_success_records_its_receipt_and_refreshes_related_properties() {
    let (rig, peer) = setup(v13());
    block_on(rig.run(|c| async move {
        let blow = function(&c, BLOW);
        eventually(|| {
            c.context.direct_candidate(DID).is_ok()
                && blow
                    .snapshot()
                    .fan()
                    .is_some_and(|fan| fan.speed.value == Some(2))
                && work(&c)
                    .shared_feedback()
                    .temperature
                    .as_ref()
                    .is_some_and(|temperature| temperature.value == json!(26.5))
        })
        .await;
        settle(&c).await;
        let before = peer.requests.lock().unwrap().len();

        blow.begin_fan(FanCommand::Speed(1))
            .unwrap()
            .accepted()
            .await
            .unwrap();
        let status = c
            .context
            .diagnostics()
            .devices
            .into_iter()
            .find(|device| device.did == DID)
            .unwrap();
        let last = status
            .commands
            .into_iter()
            .find(|command| command.channel == BLOW)
            .unwrap()
            .last
            .unwrap();
        assert_eq!(last.actual_path, Some(PathKind::Direct));
        assert!(
            matches!(last.steps[0].receipt, StepReceipt::Accepted),
            "a successful direct low-speed command needs an Accepted receipt: {last:?}"
        );
        let expected = [HEATING, TARGET, BLOW_POWER, VENTILATION_POWER, MODE];
        run_read_rounds_until(&c.clock, || {
            let state = peer.requests.lock().unwrap();
            let fresh = &state[before..];
            let standard_ready = expected.iter().all(|binding| {
                fresh.iter().any(|request| {
                    request["method"] == "get_properties"
                        && request["params"].as_array().unwrap().iter().any(|item| {
                            item["siid"] == json!(binding.siid)
                                && item["piid"] == json!(binding.piid)
                        })
                })
            });
            let shared_ready = fresh.iter().any(|request| {
                request["method"] == "get_prop"
                    && request["params"] == json!(["bh_mode", "fan_speed_idx", "temperature"])
            });
            standard_ready && shared_ready
        })
        .await;
        let fresh = peer.requests.lock().unwrap()[before..].to_vec();
        let shared_read = fresh.iter().any(|request| {
            request["method"] == "get_prop"
                && request["params"] == json!(["bh_mode", "fan_speed_idx", "temperature"])
        });
        assert!(shared_read, "no shared readback was scheduled: {fresh:?}");
        for binding in expected {
            assert!(
                fresh.iter().any(|request| {
                    request["method"] == "get_properties"
                        && request["params"].as_array().unwrap().iter().any(|item| {
                            item["siid"] == json!(binding.siid)
                                && item["piid"] == json!(binding.piid)
                        })
                }),
                "missing related standard read {binding:?}: {fresh:?}"
            );
        }
    }));
}

#[test]
fn legacy_command_business_ack_mismatch_keeps_the_mixed_direct_connection() {
    let (rig, peer) = setup(v13());
    block_on(rig.run(|c| async move {
        let blow = function(&c, BLOW);
        eventually(|| {
            c.context.direct_candidate(DID).is_ok()
                && blow
                    .snapshot()
                    .fan()
                    .is_some_and(|fan| fan.speed.value == Some(2))
        })
        .await;
        c.clock.automatic.store(false, Ordering::Relaxed);
        *peer.ack.lock().unwrap() = json!(["unexpected"]);

        assert!(
            blow.begin_fan(FanCommand::Speed(1))
                .unwrap()
                .accepted()
                .await
                .is_err()
        );
        assert!(
            c.context.direct_candidate(DID).is_ok(),
            "an unpacked business acknowledgement shape error must not revoke the direct client"
        );
        let status = c
            .context
            .diagnostics()
            .devices
            .into_iter()
            .find(|device| device.did == DID)
            .unwrap();
        let last = status
            .commands
            .into_iter()
            .find(|command| command.channel == BLOW)
            .unwrap()
            .last
            .unwrap();
        assert_eq!(last.actual_path, Some(PathKind::Direct));
        assert!(matches!(last.steps[0].receipt, StepReceipt::Uncertain(_)));
        assert!(c.cloud.lock().unwrap().action_requests.is_empty());

        *peer.ack.lock().unwrap() = json!(["ok"]);
        let before = peer.requests.lock().unwrap().len();
        blow.begin_fan(FanCommand::Power(false))
            .unwrap()
            .accepted()
            .await
            .unwrap();
        let fresh = peer.requests.lock().unwrap()[before..].to_vec();
        assert!(fresh.iter().any(|request| {
            request["method"] == "set_properties"
                && request["params"][0]["siid"] == json!(3)
                && request["params"][0]["piid"] == json!(2)
                && request["params"][0]["value"] == json!(false)
        }));
        let reads = direct_requests(&peer, "get_prop").len();
        work(&c).refresh_shared_feedback();
        run_read_rounds_until(&c.clock, || {
            direct_requests(&peer, "get_prop").len() > reads
        })
        .await;
    }));
}

#[test]
fn failed_direct_shared_read_after_cloud_switch_does_not_consume_new_baseline() {
    let (rig, peer) = setup(v13());
    rig.network.lan_timeout.set(Duration::from_millis(100));
    let (rig, listener, cloud) = with_cloud_rig(rig);
    {
        let mut state = rig.cloud.lock().unwrap();
        state
            .rpc_results
            .insert("get_prop".into(), json!(["dry", 13, 27.0]));
    }
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            let heater = function(&c, HEATER);
            eventually(|| {
                c.context.direct_candidate(DID).is_ok()
                    && c.context.cloud_candidate(DID, true).is_ok()
                    && work(&c).shared_feedback().source == Some(PathKind::Direct)
                    && heater
                        .snapshot()
                        .heater()
                        .is_some_and(|heater| heater.current_temperature.value == Some(26.5))
            })
            .await;
            settle(&c).await;

            peer.hold_read.store(true, Ordering::Relaxed);
            let before = direct_requests(&peer, "get_prop").len();
            work(&c).refresh_shared_feedback();
            run_read_rounds_until(&c.clock, || {
                direct_requests(&peer, "get_prop").len() > before
            })
            .await;

            // A newer demand exists while the old direct read is still in
            // flight. The old timeout must not record a problem for it, and
            // the replacement cloud request must be observed within 2 seconds.
            work(&c).refresh_shared_feedback();
            let (release, gate) = flume::bounded(1);
            c.cloud.lock().unwrap().rpc_gate = Some(gate);
            let rpc_before = c.cloud.lock().unwrap().rpc_reads.len();
            run_read_rounds_until(&c.clock, || {
                c.context.direct_candidate(DID).is_err()
                    && matches!(
                        c.context.read_path_for_input(
                            DID,
                            SHARED_FEEDBACK_CHANNEL,
                            ReadInput::SharedFeedback
                        ),
                        Some(crate::xiaomi::adapter::routing::ControlPath::Cloud(_))
                    )
                    && c.cloud.lock().unwrap().rpc_reads.len() > rpc_before
            })
            .await;
            assert!(
                work(&c)
                    .refresh
                    .borrow()
                    .input_problem(SHARED_FEEDBACK_CHANNEL, ReadInput::SharedFeedback)
                    .is_none(),
                "the old failed direct flight must not record a problem for the new cloud baseline"
            );

            c.cloud.lock().unwrap().rpc_gate = None;
            release.send(()).unwrap();
            peer.hold_read.store(false, Ordering::Relaxed);
            run_read_rounds_until(&c.clock, || {
                work(&c).shared_feedback().source == Some(PathKind::Cloud)
                    && heater
                        .snapshot()
                        .heater()
                        .is_some_and(|heater| heater.current_temperature.value == Some(27.0))
                    && work(&c)
                        .refresh
                        .borrow()
                        .input_problem(SHARED_FEEDBACK_CHANNEL, ReadInput::SharedFeedback)
                        .is_none()
            })
            .await;
        })
        .await;
    }));
}

#[test]
fn diagnostics_show_low_speed_and_shared_candidates_without_hub() {
    let (rig, _direct) = setup(v13());
    let (rig, listener, cloud) = with_cloud_rig(rig);
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            c.announce();
            let control = &c;
            c.peer(standard_peer(), |_hub| async move {
                eventually(|| {
                    control.context.direct_candidate(DID).is_ok()
                        && control.context.cloud_candidate(DID, true).is_ok()
                        && work(control).function_observer(HEATER).is_some()
                        && work(control).shared_feedback().source == Some(PathKind::Direct)
                })
                .await;
                let communication = control.show(DID).await.communication.unwrap();
                let low = communication
                    .functions
                    .iter()
                    .find(|f| f.function == BLOW)
                    .unwrap()
                    .low_speed
                    .as_ref()
                    .unwrap();
                assert_eq!(low.candidates, [PathKind::Direct, PathKind::Cloud]);
                assert_eq!(low.selected, Some(PathKind::Direct));
                let feedback = communication.shared_feedback.unwrap();
                assert_eq!(feedback.candidates, low.candidates);
                assert_eq!(feedback.selected_read, low.selected);
                assert_eq!(feedback.source, Some(PathKind::Direct));
            })
            .await;
        })
        .await;
    }));
}

#[test]
fn low_speed_diagnostics_use_cloud_when_direct_is_unavailable() {
    let (rig, _listener, _cloud) = with_cloud_rig(Rig::custom_lights(&[(DID, MODEL, v13())]));
    block_on(rig.run(|c| async move {
        eventually(|| {
            c.context.direct_candidate(DID).is_err()
                && matches!(
                    c.context.low_speed_path(DID, BLOW),
                    Some(crate::xiaomi::adapter::routing::ControlPath::Cloud(_))
                )
                && function(&c, BLOW)
                    .snapshot()
                    .fan()
                    .is_some_and(|fan| fan.power.value.is_some())
        })
        .await;
        let communication = c.show(DID).await.communication.unwrap();
        let low = communication
            .functions
            .iter()
            .find(|f| f.function == BLOW)
            .unwrap()
            .low_speed
            .as_ref()
            .unwrap();
        assert_eq!(low.candidates, [PathKind::Cloud]);
        assert_eq!(low.selected, Some(PathKind::Cloud));
        let feedback = communication.shared_feedback.unwrap();
        assert_eq!(feedback.candidates, low.candidates);
        assert_eq!(feedback.selected_read, low.selected);
    }));
}
