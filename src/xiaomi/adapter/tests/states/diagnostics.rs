//! State interpretation and binding diagnostics.
use super::*;

#[test]
fn native_state_distinguishes_event_subscriptions_and_observation_metadata() {
    block_on(motion_rig().run(|c| async move {
        c.announce();
        let control = &c;
        c.peer(motion_peer(), |peer| async move {
            ready(control, "motion:2:1024").await;
            event(&peer, false, Some(201));
            until(|| state(control, "motion:2:1024").source_time == Some(201)).await;
            let details = control.show("one").await;
            let f = details
                .functions
                .iter()
                .find(|f| f.id == "motion:2:1024")
                .unwrap();
            let FunctionState::Motion { state } = &f.state else {
                panic!()
            };
            assert_eq!(state.active, Some(true));
            assert_eq!(state.source_time, Some(201));
            assert!(state.received_at.is_some());
            assert!(matches!(
                state.input,
                Some(StateInput::Event {
                    siid: 2,
                    eiid: 1008
                })
            ));
            assert_eq!(f.event, Some(MOTION));
            assert!(f.properties.contains(&DURATION));
            let communication = details.communication.unwrap();
            let status = communication
                .functions
                .iter()
                .find(|s| s.function == f.id)
                .unwrap();
            assert_eq!(status.observation_source, Some(PathKind::Local));
            for binding in [
                SubscriptionBinding::Property(DURATION),
                SubscriptionBinding::Event(MOTION),
            ] {
                assert!(
                    status
                        .subscriptions
                        .iter()
                        .any(|s| s.binding == binding && s.source == PathKind::Local && s.ready)
                );
            }
        })
        .await;
    }));
}
