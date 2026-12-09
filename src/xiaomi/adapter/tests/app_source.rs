//! Controlled source resources for application lifecycle tests.

use std::rc::Rc;

use super::super::{
    SourceHandle, XiaomiAdapter, directory::DeviceSlot, state::LogicalSink, work::DeviceWork,
};
use crate::{
    device::{CommandReceiver, DeviceKey, PhysicalDevice, PhysicalDeviceDescription},
    storage::{Store, tests::fixtures},
    xiaomi::capability::NativeDescription,
    xiaomi::{
        adapter::publication::SourceEntry, capability::tests::model_fixture::native_for,
        cloud::CloudClient, discovery::Discovery,
    },
};

impl SourceEntry {
    /// Build a source view for terminal tests; group views come from the real
    /// source install path, never from this helper.
    pub(crate) fn for_test(native: NativeDescription, physical: PhysicalDevice) -> Self {
        Self { native, physical }
    }
}

pub(crate) struct AppSource {
    pub(crate) adapter: XiaomiAdapter,
    pub(crate) handle: SourceHandle,
    pub(crate) physical: Option<PhysicalDevice>,
    pub(crate) receivers: Vec<CommandReceiver>,
}

impl AppSource {
    pub(crate) fn stage(&self) {
        self.handle.0.stage();
    }

    fn power_binding(
        &self,
        did: &str,
    ) -> (
        Rc<DeviceWork>,
        String,
        crate::xiaomi::capability::PropertyBinding,
    ) {
        let work = self.handle.0.directory.borrow().devices[did]
            .work
            .clone()
            .expect("test device has a source");
        let function = work
            .native
            .device()
            .functions()
            .iter()
            .find(|function| function.power().is_some())
            .expect("test device has a power function");
        let id = function.id().to_owned();
        let binding = function.power().unwrap();
        (work, id, binding)
    }

    /// Deliver a source read through the real observation ordering boundary.
    pub(crate) fn read_power(&self, value: bool) {
        let did = &self
            .physical
            .as_ref()
            .expect("test source has a device")
            .key()
            .id;
        self.power_read(did, value)();
    }

    /// Take the read stamp now and deliver the result separately.
    pub(crate) fn power_read(&self, did: &str, value: bool) -> impl FnOnce() + use<> {
        let (work, id, binding) = self.power_binding(did);
        let stamp = work
            .observations
            .read_stamp_input(&id, crate::xiaomi::capability::ReadInput::Property(binding));
        move || {
            work.observe_read_at(
                &id,
                binding,
                &stamp,
                &serde_json::json!(value),
                super::super::observations::Observation {
                    source: super::super::model::PathKind::Cloud,
                    source_time: None,
                    received_at: 1,
                },
            )
            .expect("test power is a valid source value");
        }
    }

    /// Settle the first power read through the refresh failure path.
    pub(crate) fn fail_initial_read(&self) {
        let did = &self
            .physical
            .as_ref()
            .expect("test source has a device")
            .key()
            .id;
        let (work, id, binding) = self.power_binding(did);
        work.refresh
            .borrow_mut()
            .fail_initial_for_test(&id, binding);
    }

    /// Restore a saved configuration, creating the requested initial identity
    /// only for a new database. No discovery or external transport is run.
    pub(crate) fn new(store: &Store, description: Option<PhysicalDeviceDescription>) -> Self {
        let mut configuration = store.devices().load_configuration().unwrap();
        if configuration.waiting_for_home {
            let previous = configuration.clone();
            configuration.waiting_for_home = false;
            store
                .devices()
                .commit_configuration(&previous, &configuration, &Default::default(), None)
                .unwrap();
        }
        if configuration.scope.is_none() {
            configuration.scope = Some(fixtures::scope());
            if let Some(description) = description {
                let native = native_for(&description);
                let native_description = native.physical_description(description.label());
                let mut identity = fixtures::identity(&native_description, 2);
                configuration.descriptions.push(native.raw.clone());
                identity.native = Some(native.native);
                configuration.devices.push(identity);
            }
            configuration = fixtures::save(store, &configuration);
        }
        let adapter = adapter(store);
        let derived = configuration.derive();
        *adapter.context.graph.borrow_mut() = Rc::new(derived.clone());
        let mut receivers = Vec::new();
        let mut physical = None;
        {
            let mut live = adapter.context.directory.borrow_mut();
            live.scope = configuration.scope;
            for device in configuration.devices {
                let Some(native) = device.native else {
                    continue;
                };
                let (instance, inputs) =
                    PhysicalDevice::new(derived.served[&device.key].description.clone());
                receivers.extend(inputs);
                let sink = Rc::new(LogicalSink::new(instance.clone()));
                let light_write = native
                    .device()
                    .functions()
                    .iter()
                    .any(|function| function.lighting().is_some())
                    .then(|| {
                        adapter
                            .context
                            .write_gates
                            .for_device(&device.key.id, adapter.context.clock.clone())
                    });
                let work = Rc::new(DeviceWork::new(
                    native,
                    sink,
                    adapter.context.refresh_changed.clone(),
                    adapter.context.initial_reads_changed.clone(),
                    adapter.context.configuration_changed.clone(),
                    light_write,
                ));
                let candidate = crate::xiaomi::capability::SourceDescription {
                    raw: configuration
                        .descriptions
                        .iter()
                        .find(|raw| raw.key == device.key)
                        .unwrap()
                        .clone(),
                    native: Some(work.native.clone()),
                };
                let slot = DeviceSlot {
                    work: Some(work),
                    latest_description: Some(candidate),
                    ..Default::default()
                };
                live.devices.insert(device.key.id, slot);
                physical = Some(instance);
            }
        }
        let handle = adapter.source_handle();
        Self {
            adapter,
            handle,
            physical,
            receivers,
        }
    }

    /// Use the production account scope check against an existing database.
    pub(crate) fn from_account(store: &Store, discovery: Discovery) -> Self {
        let adapter = test_adapter(store, discovery);
        let handle = adapter.source_handle();
        Self {
            adapter,
            handle,
            physical: None,
            receivers: Vec::new(),
        }
    }

    pub(crate) fn confirm_all(&self) {
        for (did, slot) in &mut self.handle.0.directory.borrow_mut().devices {
            slot.confirmed = true;
            let raw = &slot.latest_description.as_ref().unwrap().raw;
            slot.cloud_access = Some(crate::xiaomi::mijia::CloudDeviceInfo {
                did: did.clone(),
                model: raw.model.clone(),
                instance_type: raw.instance_type.clone(),
                online: false,
                lan: crate::xiaomi::mijia::LanCredentials::NotIp,
            });
        }
    }

    pub(crate) fn forbid(&self, did: &str) {
        self.handle
            .0
            .directory
            .borrow_mut()
            .devices
            .get_mut(did)
            .unwrap()
            .cloud_forbidden = true;
    }

    pub(crate) fn allow(&self, did: &str) {
        self.handle
            .0
            .directory
            .borrow_mut()
            .devices
            .get_mut(did)
            .unwrap()
            .cloud_forbidden = false;
    }

    pub(crate) fn remove(&self, did: &str) -> Result<(), crate::xiaomi::adapter::AdapterError> {
        self.handle.0.remove(did)
    }

    pub(crate) fn scope(&self, scope: crate::configuration::Scope) {
        self.handle.0.directory.borrow_mut().scope = Some(scope);
    }

    pub(crate) fn rematch_home(&self, scope: crate::configuration::Scope) -> mdns_sd::ServiceEvent {
        let group_id = scope.group_id();
        let event = super::support::home_announcement(
            "127.0.0.1:8883".parse().unwrap(),
            &scope.uid,
            &scope.home_id,
            "hub",
            123,
        );
        let mut directory = self.handle.0.directory.borrow_mut();
        directory.remember_rematch(vec![crate::xiaomi::mijia::OwnedHome {
            uid: scope.uid.clone(),
            home_id: scope.home_id.clone(),
            group_id,
            dids: Vec::new(),
        }]);
        directory.scope = Some(scope);
        directory.confirm_scope();
        event
    }

    pub(crate) fn describe(&self, description: PhysicalDeviceDescription) {
        let mut live = self.handle.0.directory.borrow_mut();
        let slot = live
            .devices
            .entry(description.key().id.clone())
            .or_default();
        let mut native = native_for(&description);
        native.raw.name = Some(description.label().to_owned());
        slot.latest_description = Some(native.into());
        slot.confirmed = true;
    }

    pub(crate) fn directory_name(&self, key: &DeviceKey, name: &str) {
        let mut live = self.handle.0.directory.borrow_mut();
        let slot = live.devices.get_mut(&key.id).unwrap();
        let native = slot.work.as_ref().unwrap().native.clone();
        slot.latest_description.as_mut().unwrap().native = Some(native);
        slot.latest_description.as_mut().unwrap().raw.name = Some(name.to_owned());
    }
}

fn adapter(store: &Store) -> XiaomiAdapter {
    let (_, events) = flume::unbounded();
    let (discovery, _driver) = Discovery::with_events(events);
    test_adapter(store, discovery)
}

fn test_adapter(store: &Store, discovery: Discovery) -> XiaomiAdapter {
    let (adapter, _) = XiaomiAdapter::new(
        store.clone(),
        CloudClient::for_test("http://127.0.0.1:9", std::time::Duration::from_secs(1)).unwrap(),
        discovery,
    )
    .unwrap();
    adapter
}
