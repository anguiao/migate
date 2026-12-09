use super::{
    credentials::Credentials,
    directory::{DescriptionOperation, DescriptionProblem, DeviceSlot, Directory},
    hub::Hub,
    model::{AdapterError, Ready, TopologyReady},
    runner::XiaomiAdapter,
    state::{Context, LogicalSink},
    tasks::TaskSet,
    work::DeviceWork,
};
use crate::{
    configuration::DerivedConfiguration,
    device::{Availability, PhysicalDevice},
    storage::Store,
    xiaomi::{auth::AuthService, cloud::CloudClient, discovery::Discovery},
};
use event_listener::Event;
use std::{
    cell::{Cell, RefCell},
    future::Future,
    pin::Pin,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
pub(super) trait Clock: Send + Sync {
    fn now(&self) -> Duration;
    fn unix_now(&self) -> i64;
    fn wait_until(&self, deadline: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

pub(super) fn system_clock() -> Arc<dyn Clock> {
    Arc::new(SystemClock(Instant::now()))
}
struct SystemClock(Instant);
impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
    fn unix_now(&self) -> i64 {
        time::OffsetDateTime::now_utc().unix_timestamp()
    }
    fn wait_until(&self, deadline: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            async_io::Timer::at(self.0 + deadline).await;
        })
    }
}
impl XiaomiAdapter {
    pub(super) fn with_services(
        store: Store,
        cloud: CloudClient,
        discovery: Discovery,
        clock: Arc<dyn Clock>,
        auth: AuthService,
        network: Rc<dyn super::network::Network>,
    ) -> Result<(Self, TopologyReady), AdapterError> {
        let credentials = auth.saved_bridge_credentials()?;
        let snapshot = store.xiaomi().current_snapshot();
        let mijia_generation = snapshot.mijia_generation();
        let ha_generation = snapshot.ha_generation();
        let stored = store.devices().load_configuration()?;
        let scope = credentials
            .as_ref()
            .and_then(|record| stored.scope.clone().filter(|scope| scope.uid == record.uid));
        let mut restored = Vec::new();
        let mut staged = Vec::new();
        let mut graph = DerivedConfiguration::default();
        if scope.is_some() {
            graph = stored.derive();
            for committed in stored.source_descriptions() {
                let raw = &committed.raw;
                if stored.is_split_alias(&raw.key) {
                    continue;
                }
                let group = stored
                    .groups
                    .iter()
                    .any(|relation| relation.group_did == raw.key.id);
                let (candidate, failure) = match raw.recognize(group) {
                    Ok(description) => (description, None),
                    Err(error) => (committed.clone(), Some(error.to_string())),
                };
                staged.push((candidate, failure));
            }
            // Native facts come only from saved admissions. The committed
            // graph decides what is published, including which lights are hidden.
            for device in &stored.devices {
                let Some(served) = graph.served.get(&device.key) else {
                    continue;
                };
                let native = device
                    .native
                    .as_ref()
                    .expect("a served device has native facts");
                let (physical, receivers) = PhysicalDevice::new(served.description.clone());
                physical
                    .set_availability(Availability::Unavailable("restoring Xiaomi access".into()));
                restored.push((device.key.clone(), native.clone(), physical, receivers));
            }
        }
        let relations = scope
            .as_ref()
            .map(|scope| super::relations::Relations::restored(scope, &stored.groups))
            .unwrap_or_default();
        let ready = Rc::new(Ready::default());
        if credentials.is_some() {
            ready.finish(Ok(()));
        }
        let report = auth.local_status()?;
        let context = Rc::new(Context {
            lifetime: Default::default(),
            commands: Rc::new(super::commands::Commands::default()),
            write_gates: super::commands::DeviceWriteGates::default(),
            notifications: RefCell::new(None),
            credentials_changed: Event::new(),
            mijia: auth.mijia_client(),
            network,
            lan_discovery: crate::xiaomi::lan::Discovery::default(),
            lan_scope_invalid: Cell::new(false),
            lan_network_changed: Event::new(),
            ha_changed: Event::new(),
            mijia_changed: Event::new(),
            refresh_changed: Rc::new(Event::new()),
            initial_reads_changed: Rc::new(Event::new()),
            credentials: RefCell::new(Credentials::restored(
                credentials,
                mijia_generation,
                ha_generation,
                report,
            )),
            directory: RefCell::new(Directory::restored(
                scope.clone(),
                relations,
                if scope.is_some() {
                    stored.split_devices.clone()
                } else {
                    Vec::new()
                },
            )),
            hub: RefCell::new(Hub::default()),
            graph: RefCell::new(Rc::new(graph)),
            store,
            tasks: TaskSet::default(),
            configuration_changed: Rc::new(Event::new()),
            configuration_committed: Rc::new(Event::new()),
            changed: Event::new(),
            routing_history: RefCell::new(Default::default()),
            status_changed: Event::new(),
            ready: ready.clone(),
            clock,

            configuration: RefCell::new(Rc::new(stored)),
            sync_requested: Cell::new(true),
            sync_changed: Event::new(),
        });
        for (key, native, physical, receivers) in restored {
            let did = key.id.clone();
            let sink = Rc::new(LogicalSink::new(physical));
            let light_write = native
                .device()
                .functions()
                .iter()
                .any(|function| function.lighting().is_some())
                .then(|| context.write_gates.for_device(&did, context.clock.clone()));
            let work = Rc::new(DeviceWork::new(
                native,
                sink.clone(),
                context.refresh_changed.clone(),
                context.initial_reads_changed.clone(),
                context.configuration_changed.clone(),
                light_write,
            ));
            let slot = DeviceSlot {
                work: Some(work.clone()),
                ..Default::default()
            };
            let virtual_group = context
                .graph
                .borrow()
                .rules
                .get(&did)
                .is_some_and(|group| !group.is_physical);
            context
                .directory
                .borrow_mut()
                .devices
                .insert(did.clone(), slot);
            if !virtual_group {
                work.refresh();
            }
            context.install_work(&did);
            context.add_consumers(work, sink, receivers);
        }
        for (description, failure) in staged {
            let did = description.raw.key.id.clone();
            {
                let mut live = context.directory.borrow_mut();
                let slot = live.devices.entry(did.clone()).or_default();
                if let Some(reason) = &failure {
                    slot.description_failed(DescriptionProblem {
                        operation: DescriptionOperation::RecognizeStored,
                        target: Some((
                            description.raw.model.clone(),
                            description.raw.instance_type.clone(),
                        )),
                        reason: reason.clone(),
                    });
                }
                slot.latest_description = Some(description);
            }
            if failure.is_some() {
                context.status_changed.notify(usize::MAX);
            }
        }
        context.update_routing("stored configuration restored");
        Ok((
            Self {
                cloud,
                auth,
                discovery,
                context,
            },
            TopologyReady(ready),
        ))
    }
}
