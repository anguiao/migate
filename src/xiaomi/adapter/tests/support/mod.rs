use super::*;
pub(super) use crate::device::Command;
use crate::xiaomi::capability::NativeDescription;
pub(super) use crate::xiaomi::capability::tests::source::SourceFixture;
pub(super) use crate::xiaomi::{
    central::tests::support::{Broker, decode_mips, encode_mips},
    discovery::SERVICE_TYPE,
};
pub(super) use crate::{
    configuration::Scope,
    device::{Availability, DeviceKey, Power},
    storage::Store,
    xiaomi::{
        central::tests::support::TlsFixture,
        cloud::CloudClient,
        discovery::Discovery,
        mijia::group_id,
        tests::support::{MockResponse, dynamic_mock_server, scoped_dynamic_mock_server},
    },
};
pub(super) use async_io::Async;
pub(super) use base64::{Engine as _, engine::general_purpose::STANDARD};
pub(super) use event_listener::Event;
pub(super) use futures_lite::future;
pub(super) use futures_lite::future::{block_on, poll_once};
pub(super) use futures_rustls::TlsAcceptor;
pub(super) use mqttbytes::{QoS, v5::*};
pub(super) use serde_json::Value;
pub(super) use serde_json::json;
pub(super) use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    net::{SocketAddr, TcpListener},
    rc::Rc,
};
pub(super) use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

mod cloud_peer;
mod groups;
mod network;
mod peer;
mod rig;
mod routing;

pub(super) use cloud_peer::{
    CloudBroker, CloudPeer, cloud_active, with_cloud_peer, with_cloud_rig, with_cloud_sensors,
};
pub(super) use groups::{
    MEMBER_COLOR, MEMBER_MODE, color_group_rig, confirmed_for, group_instance, group_record,
    ls2307_instance, repair_ready, repair_rig,
};
pub(super) use network::TestNetwork;
pub(super) use peer::{Peer, peer_run, response, topic_key};
pub(super) use rig::{Control, Rig};

pub(super) async fn assert_cloud_subscription_fallback(
    control: &Control,
    did: &str,
    function: &str,
    binding: crate::xiaomi::capability::PropertyBinding,
) {
    let status = control.context.diagnostics();
    let function = status
        .devices
        .iter()
        .find(|device| device.did == did)
        .unwrap()
        .functions
        .iter()
        .find(|current| current.function == function)
        .unwrap();
    let subscriptions = function
        .subscriptions
        .iter()
        .chain(
            function
                .properties
                .iter()
                .flat_map(|property| &property.subscriptions),
        )
        .filter(|status| {
            status.binding == super::super::model::SubscriptionBinding::Property(binding)
        })
        .collect::<Vec<_>>();
    assert_eq!(subscriptions.len(), 2, "{function:?}");
    let text = control
        .terminal()
        .handle_line(&format!("status {did}"))
        .await
        .unwrap()
        .unwrap();
    for (source, ready) in [
        (super::PathKind::Local, false),
        (super::PathKind::Cloud, true),
    ] {
        let subscription = subscriptions
            .iter()
            .find(|status| status.source == source)
            .unwrap();
        assert_eq!(subscription.ready, ready);
        assert_eq!(subscription.problem.is_some(), !ready);
        let expected = format!(
            "{source} property {}.{}: {}",
            binding.siid,
            binding.piid,
            if ready { "ready" } else { "not ready" }
        );
        assert_eq!(text.matches(&expected).count(), 1, "{text}");
    }
}

/// Report the hub's explicit offline result through the production device path.
pub(super) fn local_device_offline(
    context: &super::super::state::Context,
    handle: &crate::xiaomi::central::SessionHandle,
    did: &str,
) {
    use crate::xiaomi::central::{CentralError, RequestOutcome, RequestStage};

    let work = context.directory.borrow().devices[did]
        .work
        .clone()
        .unwrap();
    context.local_device_outcome(
        handle,
        &work,
        &RequestOutcome::<()> {
            result: Err(CentralError::Rejected(-10_007)),
            stage: RequestStage::BusinessResult,
            timeout: None,
        },
    );
}

/// Test-only outage/removal simulation: close the installed runtime authority
/// and retire its attachments without going through description handling.
pub(super) fn force_unavailable(context: &super::super::state::Context, did: &str, reason: &str) {
    let reason = reason.to_owned();
    if let Some(slot) = context.directory.borrow_mut().devices.get_mut(did) {
        slot.description_failed(super::super::directory::DescriptionProblem {
            operation: super::super::directory::DescriptionOperation::Load,
            target: None,
            reason: reason.clone(),
        });
    }
    if let Some(work) = context
        .directory
        .borrow()
        .devices
        .get(did)
        .and_then(|slot| slot.work.clone())
    {
        work.physical()
            .set_availability(Availability::Unavailable(reason.clone()));
    }
    context.retire_work(did);
    context.changed.notify(usize::MAX);
    context.refresh_group_states(did);
}

pub(super) fn sensor_native(did: &str) -> SourceFixture {
    SourceFixture::new(
        did,
        "miaomiaoce.sensor_ht.t6",
        serde_json::from_str(include_str!(
            "../../../../../tests/fixtures/miot/miaomiaoce-t6.json"
        ))
        .unwrap(),
    )
}

pub(super) fn sensor_native_without_battery(did: &str) -> SourceFixture {
    let mut instance = sensor_native(did).raw.instance;
    instance["services"]
        .as_array_mut()
        .unwrap()
        .retain(|service| {
            !service["type"]
                .as_str()
                .unwrap()
                .contains(":service:battery:")
        });
    SourceFixture::new(did, "miaomiaoce.sensor_ht.t6", instance)
}

pub(super) fn cached(_uid: &str, did: &str, multi: bool) -> SourceFixture {
    let (model, text) = if multi {
        (
            "cuco.plug.cp7pd",
            include_str!("../../../../../tests/fixtures/miot/cuco-cp7pd.json"),
        )
    } else {
        (
            "cuco.plug.v3",
            include_str!("../../../../../tests/fixtures/miot/outlet.json"),
        )
    };
    SourceFixture::new(did, model, serde_json::from_str(text).unwrap())
}

pub(super) fn scope(uid: &str) -> Scope {
    Scope {
        uid: uid.into(),
        home_id: "local".into(),
    }
}
/// Commit a current-store configuration with identities and native facts.
pub(super) fn commit_natives(store: &Store, uid: &str, natives: &[SourceFixture]) {
    use crate::configuration::{CommittedConfiguration, CommittedDevice, CommittedFunction};
    let mut configuration = CommittedConfiguration {
        sensor_bindings: Default::default(),
        relay_channels: Vec::new(),
        split_devices: Vec::new(),
        scope: Some(scope(uid)),
        waiting_for_home: false,
        root_version: 1,
        max_endpoint: 1,
        descriptions: Vec::new(),
        devices: Vec::new(),
        groups: Vec::new(),
    };
    let mut endpoint = 2u16;
    for native in natives {
        let id = native.device().key().id.clone();
        let functions = native
            .device()
            .functions()
            .iter()
            .enumerate()
            .map(|(index, function)| CommittedFunction {
                id: function.id().to_owned(),
                endpoint: endpoint + 1 + index as u16,
            })
            .collect();
        configuration.devices.push(CommittedDevice {
            key: native.device().key().clone(),
            unique_id: crate::storage::tests::fixtures::unique(&id),
            endpoint,
            label: format!("name {id}"),
            configuration_version: 1,
            functions,
            native: Some(native.native.clone()),
        });
        configuration.descriptions.push(native.raw.clone());
        endpoint += native.device().functions().len() as u16 + 1;
    }
    configuration.devices.sort_by(|a, b| a.key.cmp(&b.key));
    crate::storage::tests::fixtures::save(store, &configuration);
}
pub(super) struct TestClock {
    pub(super) unix_start: i64,
    pub(super) elapsed: Mutex<Duration>,
    pub(super) deadlines: Mutex<Vec<Duration>>,
    pub(super) changed: Event,
    pub(super) automatic: std::sync::atomic::AtomicBool,
}
impl Default for TestClock {
    fn default() -> Self {
        Self {
            unix_start: time::OffsetDateTime::now_utc().unix_timestamp(),
            elapsed: Default::default(),
            deadlines: Default::default(),
            changed: Event::new(),
            automatic: Default::default(),
        }
    }
}
impl TestClock {
    pub(super) fn wall(&self) -> i64 {
        self.unix_start + self.now().as_secs() as i64
    }
    pub(super) fn advance(&self, by: Duration) {
        *self.elapsed.lock().unwrap() += by;
        self.changed.notify(usize::MAX);
    }
}
impl Clock for TestClock {
    fn now(&self) -> Duration {
        *self.elapsed.lock().unwrap()
    }
    fn unix_now(&self) -> i64 {
        self.wall()
    }
    fn wait_until(&self, deadline: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        self.deadlines.lock().unwrap().push(deadline);
        Box::pin(async move {
            loop {
                let listener = self.changed.listen();
                if self.now() >= deadline {
                    return;
                }
                listener.await;
            }
        })
    }
}

pub(super) fn memory_hub_session() -> crate::xiaomi::central::SessionHandle {
    crate::xiaomi::central::SessionDriver::ready_for_test(
        futures_lite::io::Cursor::new(Vec::<u8>::new()),
        Duration::from_secs(1),
    )
    .0
}

pub(super) fn install_memory_hub(rig: &Rig) -> crate::xiaomi::central::SessionHandle {
    let context = &rig.source.context;
    let handle = memory_hub_session();
    context
        .hub
        .borrow_mut()
        .install(super::super::hub::Session::new(handle.clone()));
    context.local_list_success(&handle);
    context.observe_access(vec![super::list_scheduling::observation(
        &rig.data[0],
        true,
    )]);
    context.reconcile_all().unwrap();
    handle
}

pub(super) fn announcement(
    address: SocketAddr,
    uid: &str,
    name: &str,
    hub: u64,
) -> mdns_sd::ServiceEvent {
    home_announcement(address, uid, "local", name, hub)
}

pub(super) fn home_announcement(
    address: SocketAddr,
    uid: &str,
    home: &str,
    name: &str,
    hub: u64,
) -> mdns_sd::ServiceEvent {
    let mut profile = [0; 23];
    profile[1..9].copy_from_slice(&hub.to_be_bytes());
    profile[9..17].copy_from_slice(
        &u64::from_str_radix(&group_id(uid, home), 16)
            .unwrap()
            .to_le_bytes(),
    );
    profile[20] = 0x10;
    profile[22] = 2;
    let profile = STANDARD.encode(profile);
    mdns_sd::ServiceEvent::ServiceResolved(Box::new(
        mdns_sd::ServiceInfo::new(
            SERVICE_TYPE,
            name,
            "isolated.local.",
            address.ip().to_string(),
            address.port(),
            &[("profile", profile.as_str())][..],
        )
        .unwrap()
        .as_resolved_service(),
    ))
}
#[track_caller]
pub(super) fn until(mut predicate: impl FnMut() -> bool) -> impl Future<Output = ()> {
    let caller = std::panic::Location::caller();
    async move {
        let _waiting = OnTestPanic(|| eprintln!("Waiting for the test condition at {caller}"));
        // Let ready futures run, then give socket peers and child processes time on the CPU.
        for _ in 0..8 {
            if predicate() {
                return;
            }
            future::yield_now().await;
        }
        while !predicate() {
            async_io::Timer::after(Duration::from_millis(1)).await;
        }
    }
}

#[track_caller]
pub(super) fn until_with_timeout(
    timeout: Duration,
    predicate: impl FnMut() -> bool,
) -> impl Future<Output = ()> {
    future::or(until(predicate), async move {
        async_io::Timer::after(timeout).await;
        panic!("test condition timed out after {timeout:?}");
    })
}

pub(super) struct OnTestPanic<F: Fn()>(pub(super) F);

impl<F: Fn()> Drop for OnTestPanic<F> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            (self.0)();
        }
    }
}
pub(super) fn function(
    context: &super::super::state::Context,
    did: &str,
    id: &str,
) -> crate::device::Function {
    context
        .physical(&DeviceKey::new("xiaomi", did))
        .unwrap()
        .function(id)
        .unwrap()
}
#[track_caller]
pub(super) fn initialized(c: &Control, peer: &Peer, dids: &[&str]) -> impl Future<Output = ()> {
    until(move || {
        dids.iter().all(|did| {
            c.context
                .physical(&DeviceKey::new("xiaomi", *did))
                .is_some_and(|physical| {
                    physical.availability() == Availability::Available
                        && physical
                            .functions()
                            .iter()
                            .all(|function| function.snapshot().power() != Some(Power::Unknown))
                        && c.context
                            .directory
                            .borrow()
                            .devices
                            .get(*did)
                            .and_then(|slot| slot.work.as_ref())
                            .is_some_and(|work| {
                                // Every function owns one or more native
                                // property bindings, not one per channel.
                                work.test_local_subscribed_len() == work.bindings().len()
                            })
                })
        }) && peer
            .state
            .borrow()
            .seen
            .iter()
            .filter(|(op, _)| op == "getDevList")
            .count()
            >= 1
    })
}
/// Drive registered per-device read spacing without crossing a periodic polling interval.
#[track_caller]
pub(super) fn run_read_rounds_until(
    clock: &TestClock,
    mut done: impl FnMut() -> bool,
) -> impl Future<Output = ()> {
    let limit = clock.now() + Duration::from_secs(3);
    until(move || {
        if done() {
            return true;
        }
        let now = clock.now();
        let nearest = clock
            .deadlines
            .lock()
            .unwrap()
            .iter()
            .copied()
            .filter(|d| *d > now && *d <= limit && *d <= now + Duration::from_millis(200))
            .min();
        if let Some(next) = nearest {
            clock.advance(next - now);
        }
        false
    })
}
pub(super) async fn advance_to(clock: &TestClock, deadline: Duration) {
    until(|| clock.deadlines.lock().unwrap().contains(&deadline)).await;
    clock.advance(deadline - clock.now());
}

#[track_caller]
pub(super) fn exhaust_read_retries(
    clock: &TestClock,
    work: &crate::xiaomi::adapter::work::DeviceWork,
    id: &str,
    binding: crate::xiaomi::capability::PropertyBinding,
) -> impl Future<Output = ()> {
    until(move || {
        let refresh = work.refresh.borrow();
        let now = clock.now();
        if let Some(deadline) = refresh.property_ready_at(id, binding)
            && deadline > now
        {
            clock.advance(deadline - now);
        }
        refresh.property_problem(id, binding).is_some() && !refresh.contains(id, binding)
    })
}

pub(super) fn accepted(did: &str, siid: u32, code: i32) -> Value {
    json!({"result":[{"did":did,"siid":siid,"piid":1,"code":code}]})
}

/// Rebuild a valid native description around an explicit function list.
pub(super) fn device_with_functions(
    device: &crate::xiaomi::capability::ParsedDevice,
    functions: Vec<crate::xiaomi::capability::ParsedFunction>,
) -> crate::xiaomi::capability::ParsedDevice {
    crate::xiaomi::capability::ParsedDevice::new(
        device.key().clone(),
        functions,
        device.refresh_trigger(),
    )
    .unwrap()
}

pub(super) fn device_with_key(
    device: &crate::xiaomi::capability::ParsedDevice,
    id: &str,
) -> crate::xiaomi::capability::ParsedDevice {
    crate::xiaomi::capability::ParsedDevice::new(
        crate::device::DeviceKey::new(device.key().source.clone(), id),
        device.functions().to_vec(),
        device.refresh_trigger(),
    )
    .unwrap()
}

/// Rebuild a light description with a different native temperature grid.
pub(super) fn device_with_temperature_grid(
    device: &crate::xiaomi::capability::ParsedDevice,
    grid: crate::device::NumericRange,
) -> crate::xiaomi::capability::ParsedDevice {
    use crate::xiaomi::capability::{
        BrightnessBinding, ColorBinding, LightBindings, ModeBinding, ParsedFunction,
        TemperatureBinding,
    };
    let function = &device.functions()[0];
    let light = function.lighting().unwrap();
    let brightness = light.brightness().map(|binding| {
        BrightnessBinding::new(binding.property(), binding.format(), binding.range()).unwrap()
    });
    let temperature = TemperatureBinding::new(
        light.temperature().unwrap().property(),
        light.temperature().unwrap().format(),
        grid,
    )
    .unwrap();
    let color = light
        .color()
        .map(|binding| ColorBinding::new(binding.property(), binding.format()).unwrap());
    let mode = light.mode().map(|binding| {
        ModeBinding::new(
            binding.property(),
            binding.format(),
            binding.temperature_value(),
            binding.rgb_value(),
        )
        .unwrap()
    });
    let lighting = LightBindings::new(brightness, Some(temperature), color, mode).unwrap();
    let function = ParsedFunction::light(
        function.id(),
        function.label(),
        function.power().expect("light power"),
        lighting,
    );
    device_with_functions(device, vec![function])
}

pub(super) fn device_with_brightness_format(
    device: &crate::xiaomi::capability::ParsedDevice,
    format: crate::xiaomi::capability::NumericFormat,
) -> crate::xiaomi::capability::ParsedDevice {
    use crate::xiaomi::capability::{
        BrightnessBinding, ColorBinding, LightBindings, ModeBinding, ParsedFunction,
        TemperatureBinding,
    };
    let function = &device.functions()[0];
    let light = function.lighting().unwrap();
    let brightness = light.brightness().map(|binding| {
        BrightnessBinding::new(binding.property(), format, binding.range()).unwrap()
    });
    let temperature = light.temperature().map(|binding| {
        TemperatureBinding::new(binding.property(), binding.format(), binding.range()).unwrap()
    });
    let color = light
        .color()
        .map(|binding| ColorBinding::new(binding.property(), binding.format()).unwrap());
    let mode = light.mode().map(|binding| {
        ModeBinding::new(
            binding.property(),
            binding.format(),
            binding.temperature_value(),
            binding.rgb_value(),
        )
        .unwrap()
    });
    let lighting = LightBindings::new(brightness, temperature, color, mode).unwrap();
    let function = ParsedFunction::light(
        function.id(),
        function.label(),
        function.power().expect("light power"),
        lighting,
    );
    device_with_functions(device, vec![function])
}

/// Test shorthand for source-boundary observations without a supplied update
/// time. Production callers always use the explicit `_at` APIs.
pub(super) trait DeviceWorkTestExt {
    fn notify_value(
        &self,
        binding: crate::xiaomi::capability::PropertyBinding,
        value: &Value,
        cached_report: bool,
        takeover: bool,
    ) -> bool;
    fn observe_read(
        &self,
        id: &str,
        binding: crate::xiaomi::capability::PropertyBinding,
        stamp: &crate::xiaomi::adapter::observations::ReadStamp,
        value: &Value,
    ) -> Result<(), crate::xiaomi::capability::CapabilityError>;
}
impl DeviceWorkTestExt for super::super::work::DeviceWork {
    fn notify_value(
        &self,
        binding: crate::xiaomi::capability::PropertyBinding,
        value: &Value,
        cached_report: bool,
        takeover: bool,
    ) -> bool {
        self.notify_value_at(binding, value, None, cached_report, takeover, 0)
    }
    fn observe_read(
        &self,
        id: &str,
        binding: crate::xiaomi::capability::PropertyBinding,
        stamp: &crate::xiaomi::adapter::observations::ReadStamp,
        value: &Value,
    ) -> Result<(), crate::xiaomi::capability::CapabilityError> {
        self.observe_read_at(
            id,
            binding,
            stamp,
            value,
            Observation {
                source: PathKind::Local,
                source_time: None,
                received_at: 0,
            },
        )
    }
}

impl super::super::state::Context {
    pub(super) fn physical(&self, key: &DeviceKey) -> Option<crate::device::PhysicalDevice> {
        self.directory
            .borrow()
            .devices
            .get(&key.id)
            .and_then(|slot| slot.work.as_ref())
            .filter(|work| work.key == *key)
            .map(|work| work.physical())
    }

    pub(super) fn physical_devices(&self) -> Vec<crate::device::PhysicalDevice> {
        self.directory
            .borrow()
            .devices
            .values()
            .filter_map(|slot| slot.work.as_ref())
            .map(|work| work.physical())
            .collect()
    }
}
