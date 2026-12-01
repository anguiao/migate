pub(super) use crate::terminal::bridge::tests::support::terminal_command;

impl Bridge<'_> {
    /// Test convenience over the real advertisement lifecycle.
    pub(super) async fn run(
        &self,
        configuration: crate::matter::MatterConfiguration,
        port: u16,
        report_pairing: impl Fn(PairingEvent) -> std::io::Result<()>,
    ) -> Result<(), RuntimeError> {
        self.run_with_advertisement(
            configuration,
            &mut crate::matter::Advertisement::new(port),
            report_pairing,
        )
        .await
    }
}

mod context;
mod fan;
mod reports;
mod requests;
mod source;
pub(in crate::matter) use context::Context;
pub(super) use context::attr;
pub(super) use fan::{fan_device, fan_device_levels, fan_model, observe_fan_state};
pub(super) use reports::{read_bytes, report_dataver, report_value};
pub(in crate::matter) use requests::assert_constraint_after_data_version;
pub(super) use requests::{
    assert_fan_mode_constraints, assert_receipt_error, assert_unpublished_surface,
};
pub(crate) use source::{
    PublishedLightModel, PublishedRelayModel, persisted_root_version, running_parts,
};

use super::*;
use crate::{
    device::CommandReceiver,
    matter::{LabelWriter, PublishedEntry, PublishedFunction, PublishedIdentity},
    storage::{StorageError, Store},
};
use std::rc::Rc;

pub(super) fn physical(
    id: &str,
    multi: bool,
) -> (crate::device::PhysicalDevice, Vec<CommandReceiver>) {
    let functions = if multi {
        vec![
            ("outlet_1", "开关 1"),
            ("outlet_2", "开关 2"),
            ("usb", "USB"),
        ]
    } else {
        vec![("main", "主电源")]
    };
    crate::device::PhysicalDevice::new(
        crate::device::PhysicalDeviceDescription::new(
            DeviceKey::new("xiaomi", id),
            format!("Outlet {id}"),
            functions
                .into_iter()
                .map(|(id, label)| crate::device::FunctionDescription {
                    id: id.into(),
                    label: label.into(),
                    kind: FunctionKind::Outlet,
                })
                .collect(),
        )
        .unwrap(),
    )
}
pub(crate) fn test_device() -> (PhysicalDevice, CommandReceiver) {
    let (device, mut receivers) = physical("test-outlet", false);
    device.set_label("Test Outlet".into());
    (device, receivers.remove(0))
}

pub(in crate::matter) fn light(rgb: bool) -> (PhysicalDevice, CommandReceiver) {
    let interval = crate::device::TemperatureInterval::new(2700, 6500).unwrap();
    light_with(if rgb {
        LightProfile::ExtendedColor(interval)
    } else {
        LightProfile::ColorTemperature(interval)
    })
}

pub(in crate::matter) fn light_with(profile: LightProfile) -> (PhysicalDevice, CommandReceiver) {
    let outlet = physical("test-light", false).0.description();
    let mut functions = outlet.functions().to_vec();
    functions[0].kind = FunctionKind::Light(profile);
    let description = crate::device::PhysicalDeviceDescription::new(
        outlet.key().clone(),
        outlet.label(),
        functions,
    )
    .unwrap();
    let (device, mut receivers) = PhysicalDevice::new(description);
    (device, receivers.remove(0))
}

/// Explicit protocol input; endpoints and function identities belong to the test.
pub(in crate::matter) fn entry(
    device: &PhysicalDevice,
    endpoint: u16,
    functions: &[(&str, u16)],
) -> PublishedEntry {
    PublishedEntry {
        device: device.clone(),
        identity: PublishedIdentity {
            endpoint,
            unique_id: format!("{endpoint:032x}"),
            configuration_version: 1,
            functions: functions
                .iter()
                .map(|(id, endpoint)| PublishedFunction {
                    id: (*id).into(),
                    endpoint: *endpoint,
                })
                .collect(),
            relay: None,
        },
    }
}

pub(in crate::matter) fn single_entry(device: &PhysicalDevice) -> PublishedEntry {
    entry(
        device,
        3,
        &[(device.functions()[0].description().id.as_str(), 2)],
    )
}

pub(in crate::matter) fn test_matter() -> Matter<'static> {
    Matter::new(
        &rs_matter::dm::devices::test::TEST_DEV_DET,
        TEST_DEV_COMM,
        &TEST_DEV_ATT,
        MATTER_PORT,
    )
}

pub(in crate::matter) fn model_handler<'a>(
    matter: &'a Matter<'a>,
    entries: Vec<PublishedEntry>,
) -> crate::matter::model::Model<'a> {
    crate::matter::model::handler_from(matter, entries, rand::rng(), Rc::new(NoLabels))
}

/// Label persistence tests supply the real App instead.
pub(in crate::matter) struct NoLabels;
impl LabelWriter for NoLabels {
    fn write_label(&self, _: &DeviceKey, _: &str) -> Result<(), StorageError> {
        panic!("label writes require an application fixture")
    }
    fn relay_label(
        &self,
        _: &crate::configuration::Scope,
        _: &crate::device::FunctionKey,
    ) -> Option<String> {
        None
    }
    fn write_relay_label(
        &self,
        _: &crate::configuration::Scope,
        _: &crate::device::FunctionKey,
        _: &str,
    ) -> Result<(), StorageError> {
        panic!("relay label writes require an application fixture")
    }
}

pub(super) fn startup_error(store: &Store) -> RuntimeError {
    let identity = store.load_identity().unwrap();
    let (device, _receiver) = test_device();
    let bridge = Bridge::new(store, &identity, Rc::new(NoLabels));
    block_on(or(
        bridge.run(
            crate::matter::MatterConfiguration {
                entries: vec![single_entry(&device)],
                root_version: 1,
            },
            0,
            |_| Ok(()),
        ),
        async {
            async_io::Timer::after(std::time::Duration::from_secs(5)).await;
            panic!("startup did not report invalid storage");
        },
    ))
    .unwrap_err()
}
