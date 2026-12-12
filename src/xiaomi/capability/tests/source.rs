//! Source fixtures retain the exact input used to recognize their native model.

use crate::{
    configuration::CommittedConfiguration,
    device::DeviceKey,
    xiaomi::capability::{
        BatteryBinding, CapabilityError, NativeDescription, ParsedFunction, PropertyBinding,
        RawDescription, RecognitionMetadata, SourceDescription,
    },
};
use serde_json::Value;

#[derive(Clone, Debug)]
pub(crate) struct SourceFixture {
    pub(crate) raw: RawDescription,
    pub(crate) native: NativeDescription,
}

impl SourceFixture {
    pub(crate) fn new(id: &str, model: &str, instance: Value) -> Self {
        let raw = RawDescription::new(
            DeviceKey::new("xiaomi", id),
            model.into(),
            None,
            instance["type"].as_str().unwrap().into(),
            instance,
            None,
        )
        .unwrap();
        let description = raw.recognize(false).unwrap();
        Self {
            raw: description.raw,
            native: description.native.unwrap(),
        }
    }

    /// Both published strip6 descriptions keep power and brightness at 2.1 and 2.2.
    /// Version 2 adds color temperature at 2.4.
    pub(crate) fn strip6(id: &str) -> [Self; 2] {
        [
            include_str!("../../../../tests/fixtures/miot/yeelink-strip6-v1.json"),
            include_str!("../../../../tests/fixtures/miot/yeelink-strip6-v2.json"),
        ]
        .map(|data| {
            Self::new(
                id,
                "yeelink.light.strip6",
                serde_json::from_str(data).unwrap(),
            )
        })
    }

    /// A previous bridge release recognized a subset of the same cached description.
    pub(crate) fn previously_recognized(&self, ids: &[&str], battery: bool) -> Self {
        let device = self.device();
        let functions = device
            .functions()
            .iter()
            .filter(|f| ids.contains(&f.id()))
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(functions.len(), ids.len());
        let mut recognition = device.recognition().clone();
        recognition.core.retain(|id| ids.contains(&id.as_str()));
        let parsed = crate::xiaomi::capability::ParsedDevice::from_parts(
            device.key().clone(),
            functions,
            device.refresh_trigger(),
            if battery {
                device.battery().cloned()
            } else {
                None
            },
            None,
            recognition,
        )
        .unwrap();
        Self {
            raw: self.raw.clone(),
            native: NativeDescription::new(
                self.model().into(),
                self.instance_type().into(),
                parsed,
            )
            .unwrap(),
        }
    }

    pub(crate) fn committed(configuration: &CommittedConfiguration, id: &str) -> Self {
        let key = DeviceKey::new("xiaomi", id);
        Self {
            raw: configuration
                .descriptions
                .iter()
                .find(|raw| raw.key == key)
                .unwrap()
                .clone(),
            native: configuration.device(&key).unwrap().native.clone().unwrap(),
        }
    }
}

impl std::ops::Deref for SourceFixture {
    type Target = NativeDescription;

    fn deref(&self) -> &Self::Target {
        &self.native
    }
}

impl From<SourceFixture> for SourceDescription {
    fn from(fixture: SourceFixture) -> Self {
        Self {
            raw: fixture.raw,
            native: Some(fixture.native),
        }
    }
}

impl crate::xiaomi::capability::ParsedDevice {
    pub(crate) fn new(
        key: DeviceKey,
        functions: Vec<ParsedFunction>,
        refresh_trigger: Option<PropertyBinding>,
    ) -> Result<Self, CapabilityError> {
        Self::new_with_battery(key, functions, refresh_trigger, None)
    }
    pub(crate) fn new_with_battery(
        key: DeviceKey,
        functions: Vec<ParsedFunction>,
        refresh_trigger: Option<PropertyBinding>,
        battery: Option<BatteryBinding>,
    ) -> Result<Self, CapabilityError> {
        Self::from_parts(
            key,
            functions,
            refresh_trigger,
            battery,
            None,
            RecognitionMetadata {
                category: "test".into(),
                core: Vec::new(),
                patches: Vec::new(),
                diagnostics: Vec::new(),
            },
        )
    }
}
