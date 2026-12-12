use super::*;

impl RefreshState {
    pub(in crate::xiaomi::adapter) fn property_ready_at(
        &self,
        id: &str,
        binding: PropertyBinding,
    ) -> Option<Duration> {
        self.pending
            .iter()
            .find(|read| read.id == id && read.input.property() == Some(binding))
            .map(|read| read.ready_at)
    }

    pub(in crate::xiaomi::adapter) fn fail_initial_for_test(
        &mut self,
        id: &str,
        binding: PropertyBinding,
    ) {
        self.complete(
            Refresh {
                id: id.to_owned(),
                input: ReadInput::Property(binding),
                attempts: 0,
                ready_at: Duration::ZERO,
                periodic: false,
                baseline: None,
            },
            ReadResult::Failed("test read failed".into()),
            Duration::ZERO,
        );
    }
}

#[test]
fn dirty_again_produces_exactly_one_follow_up_read() {
    let mut state = RefreshState::default();
    let binding = PropertyBinding { siid: 2, piid: 1 };
    let key = super::super::observations::key("main", binding);
    state.request("main", binding);
    let (_read, _flight) = state
        .reserve(
            Duration::ZERO,
            |_, _| Some(cloud_path()),
            ReadQueue::Cloud,
            ReadKind::Any,
        )
        .unwrap();
    for _ in 0..3 {
        assert!(!state.request_dirty("main", binding));
    }
    assert!(state.pending.is_empty());
    assert!(state.finish_dirty_input("main", ReadInput::Property(binding)));
    assert!(!state.dirty_again.contains(&key));
    assert_eq!(state.pending.len(), 1);
    assert!(!state.pending[0].periodic);
    assert_eq!(state.pending[0].input.property(), Some(binding));
    assert!(!state.finish_dirty_input("main", ReadInput::Property(binding)));
    assert_eq!(state.pending.len(), 1);
}

#[test]
fn periodic_read_uses_the_selected_route_and_yields_to_foreground_reads() {
    let mut state = RefreshState::default();
    let binding = PropertyBinding { siid: 2, piid: 1 };
    let other = PropertyBinding { siid: 2, piid: 2 };
    assert!(state.request_poll("main", binding));
    state.request("main", other);
    for queue in [ReadQueue::Local, ReadQueue::Direct] {
        assert!(
            state
                .reserve(
                    Duration::ZERO,
                    |_, _| Some(cloud_path()),
                    queue,
                    ReadKind::Any
                )
                .is_none()
        );
    }
    let (foreground, _) = state
        .reserve(
            Duration::ZERO,
            |_, _| Some(cloud_path()),
            ReadQueue::Cloud,
            ReadKind::Any,
        )
        .unwrap();
    assert_eq!(foreground.input.property(), Some(other));
    assert!(!foreground.periodic);
    let (periodic, _) = state
        .reserve(
            Duration::ZERO,
            |_, _| Some(cloud_path()),
            ReadQueue::Cloud,
            ReadKind::Any,
        )
        .unwrap();
    assert_eq!(periodic.input.property(), Some(binding));
    assert!(periodic.periodic);
}

#[test]
fn failed_poll_waits_for_the_next_period() {
    use crate::xiaomi::lan::{Client, Token};

    let mut state = RefreshState::default();
    let binding = PropertyBinding { siid: 2, piid: 1 };
    assert!(state.request_poll("main", binding));
    let path = ControlPath::Direct(Client::new(
        1,
        "127.0.0.1:54321".parse().unwrap(),
        Token::parse("00112233445566778899aabbccddeeff").unwrap(),
        crate::xiaomi::lan::TIMEOUT,
    ));
    let (read, _) = state
        .reserve(
            Duration::ZERO,
            |_, _| Some(path.clone()),
            ReadQueue::Direct,
            ReadKind::Any,
        )
        .unwrap();
    state.complete(
        read,
        ReadResult::Failed("read failed".into()),
        Duration::ZERO,
    );
    assert!(state.pending.is_empty());
    assert_eq!(
        state.property_problem("main", binding).as_deref(),
        Some("read failed")
    );
}

#[test]
fn satisfying_one_property_baseline_preserves_the_others() {
    let mut state = RefreshState::default();
    let bindings = [
        PropertyBinding { siid: 2, piid: 2 },
        PropertyBinding { siid: 2, piid: 3 },
        PropertyBinding { siid: 2, piid: 4 },
    ];
    for binding in bindings {
        state.request_baseline("main", binding);
    }
    let (reserved, _) = state
        .reserve(
            Duration::ZERO,
            |_, _| Some(cloud_path()),
            ReadQueue::Cloud,
            ReadKind::Any,
        )
        .unwrap();
    state.satisfy_baseline("main", bindings[0]);
    state.complete(reserved, ReadResult::Retired, Duration::ZERO);
    state.inflight.clear();
    assert!(!state.contains("main", bindings[0]));
    assert!(state.contains("main", bindings[1]));
    assert!(state.contains("main", bindings[2]));
}

fn cloud_path() -> ControlPath {
    ControlPath::Cloud(super::super::routing::CloudPath {
        uid: "account".into(),
        generation: 0,
        home_id: None,
        session: crate::xiaomi::mijia::MijiaSession::new(
            "account".into(),
            "token".into(),
            "c2VjdXJpdHk=".into(),
            "agent".into(),
        )
        .unwrap(),
    })
}

fn motion_work() -> Rc<DeviceWork> {
    use crate::{
        device::{DeviceKey, PhysicalDevice},
        xiaomi::capability::{NativeDescription, parse_device_for_model},
    };
    let instance: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/miot/xiaomi-pir1-v3.json"
    ))
    .unwrap();
    let native = NativeDescription::new(
        "xiaomi.motion.pir1".into(),
        instance["type"].as_str().unwrap().into(),
        parse_device_for_model(
            DeviceKey::new("xiaomi", "one"),
            "xiaomi.motion.pir1",
            &instance,
        )
        .unwrap(),
    )
    .unwrap();
    let (physical, _) = PhysicalDevice::new(native.device().physical_description("Motion"));
    Rc::new(DeviceWork::new(
        native,
        Rc::new(super::super::state::LogicalSink::new(physical)),
        Rc::new(event_listener::Event::new()),
        Rc::new(event_listener::Event::new()),
        Rc::new(event_listener::Event::new()),
        None,
    ))
}

#[test]
fn an_unpolled_baseline_lease_is_not_returned_after_notification() {
    let work = motion_work();
    let binding = PropertyBinding {
        siid: 2,
        piid: 1024,
    };
    let (read, flight) = {
        let mut state = work.refresh.borrow_mut();
        state.request_baseline("motion", binding);
        state
            .reserve(
                Duration::ZERO,
                |_, _| Some(cloud_path()),
                ReadQueue::Cloud,
                ReadKind::Any,
            )
            .unwrap()
    };
    // This lease exists before the read future's first poll.
    let cleanup = ReadCleanup {
        work: work.clone(),
        flight,
        read,
        retry: true,
    };
    work.refresh
        .borrow_mut()
        .satisfy_baseline("motion", binding);
    drop(cleanup);

    let state = work.refresh.borrow();
    assert!(state.pending.is_empty());
    assert!(state.inflight.is_empty());
}

#[test]
fn baseline_satisfaction_preserves_ordinary_and_new_source_demands() {
    let binding = PropertyBinding {
        siid: 2,
        piid: 1024,
    };
    for ordinary in [false, true] {
        let mut state = RefreshState::default();
        if ordinary {
            state.request("motion", binding);
        } else {
            state.request_baseline("motion", binding);
        }
        let (read, _) = state
            .reserve(
                Duration::ZERO,
                |_, _| Some(cloud_path()),
                ReadQueue::Cloud,
                ReadKind::Any,
            )
            .unwrap();
        if ordinary {
            state.satisfy_baseline("motion", binding);
        }
        state.complete(read, ReadResult::Retired, Duration::ZERO);
        assert_eq!(state.pending.len(), 1);
    }

    let mut state = RefreshState::default();
    state.request_baseline("motion", binding);
    let (old, _) = state
        .reserve(
            Duration::ZERO,
            |_, _| Some(cloud_path()),
            ReadQueue::Cloud,
            ReadKind::Any,
        )
        .unwrap();
    state.satisfy_baseline("motion", binding);
    state.request_baseline("motion", binding);
    state.complete(old, ReadResult::Retired, Duration::ZERO);
    assert_eq!(state.pending.len(), 1);
    state.inflight.clear();
    let (new, _) = state
        .reserve(
            Duration::ZERO,
            |_, _| Some(cloud_path()),
            ReadQueue::Cloud,
            ReadKind::Any,
        )
        .unwrap();
    state.complete(new, ReadResult::Retired, Duration::ZERO);
    assert_eq!(state.pending.len(), 1);

    state.request("motion", binding);
    state.satisfy_baseline("motion", binding);
    assert_eq!(state.pending.len(), 1);
}

fn returned_ordinary_demand_survives_a_pending_baseline(drop_lease: bool) {
    let work = motion_work();
    let binding = PropertyBinding {
        siid: 2,
        piid: 1024,
    };
    let (read, flight) = {
        let mut state = work.refresh.borrow_mut();
        state.request("motion", binding);
        state
            .reserve(
                Duration::ZERO,
                |_, _| Some(cloud_path()),
                ReadQueue::Cloud,
                ReadKind::Any,
            )
            .unwrap()
    };
    let mut cleanup = ReadCleanup {
        work: work.clone(),
        flight,
        read: read.clone(),
        retry: true,
    };
    work.refresh
        .borrow_mut()
        .request_baseline("motion", binding);
    if !drop_lease {
        work.refresh
            .borrow_mut()
            .complete(read, ReadResult::Retired, Duration::ZERO);
        cleanup.retry = false;
    }
    drop(cleanup);

    let mut state = work.refresh.borrow_mut();
    state.satisfy_baseline("motion", binding);
    assert!(
        state
            .reserve(
                Duration::ZERO,
                |_, _| Some(cloud_path()),
                ReadQueue::Cloud,
                ReadKind::Any
            )
            .is_some()
    );
}

#[test]
fn a_returned_read_or_dropped_lease_keeps_priority_over_a_pending_baseline() {
    for drop_lease in [false, true] {
        returned_ordinary_demand_survives_a_pending_baseline(drop_lease);
    }
}

impl RefreshState {
    pub(in crate::xiaomi::adapter) fn snapshot(&self) -> RefreshSnapshot {
        RefreshSnapshot {
            pending: self.pending.iter().cloned().collect(),
            inflight: self.inflight.keys().cloned().collect(),
            problems: self.problems.clone(),
        }
    }
    pub(in crate::xiaomi::adapter) fn exhaust_pending(
        &mut self,
        id: &str,
        binding: PropertyBinding,
    ) {
        self.pending
            .iter_mut()
            .find(|read| read.id == id && read.input == ReadInput::Property(binding))
            .unwrap()
            .attempts = 3;
    }
}

pub(in crate::xiaomi::adapter) struct RefreshSnapshot {
    pub(in crate::xiaomi::adapter) pending: Vec<Refresh>,
    pub(in crate::xiaomi::adapter) inflight: BTreeSet<PropertyKey>,
    pub(in crate::xiaomi::adapter) problems: BTreeMap<PropertyKey, String>,
}
