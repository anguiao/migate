use super::{
    credentials::Credentials,
    directory::Directory,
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
        let scope = stored.scope.clone().filter(|scope| {
            !stored.waiting_for_home
                && credentials
                    .as_ref()
                    .is_some_and(|record| scope.uid == record.uid)
        });
        let mut restored = Vec::new();
        let mut graph = DerivedConfiguration::default();
        let mut directory = Directory::restored(None, Default::default(), Vec::new());
        if let Some(scope) = scope {
            directory.restore_admissions(scope, &stored);
            graph = stored.derive();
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
            discovery,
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
            directory: RefCell::new(directory),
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
                .entry(did.clone())
                .or_default()
                .work = Some(work.clone());
            if !virtual_group {
                work.refresh();
            }
            context.install_work(&did);
            context.add_consumers(work, sink, receivers);
        }
        context.update_routing("stored configuration restored");
        Ok((
            Self {
                cloud,
                auth,
                context,
            },
            TopologyReady(ready),
        ))
    }
}
