//! Validated source input and its paired recognition result.

use super::{CapabilityError, NativeDescription, description::Description, parse_device_for_model};
use crate::device::DeviceKey;
use serde_json::Value;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum SourceDiagnostic {
    UnsupportedDevice,
    Problem(String),
}

impl std::fmt::Display for SourceDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedDevice => CapabilityError::UnsupportedDevice.fmt(f),
            Self::Problem(reason) => f.write_str(reason),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RawDescription {
    pub(crate) key: DeviceKey,
    pub(crate) model: String,
    pub(crate) name: Option<String>,
    pub(crate) instance_type: String,
    pub(crate) instance: Value,
    pub(crate) diagnostic: Option<SourceDiagnostic>,
}

/// The source document and the effective model produced from that document.
/// Unsupported input still retains its raw description and diagnostic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SourceDescription {
    pub(crate) raw: RawDescription,
    pub(crate) native: Option<NativeDescription>,
}

impl RawDescription {
    /// Validate source identity and the complete document at the boundary.
    pub(crate) fn new(
        key: DeviceKey,
        model: String,
        name: Option<String>,
        instance_type: String,
        instance: Value,
        diagnostic: Option<String>,
    ) -> Result<Self, CapabilityError> {
        super::validate_source_identity(&key)?;
        if model.is_empty() || model.chars().any(char::is_control) {
            return Err(CapabilityError::InvalidDescription("native model"));
        }
        if name
            .as_ref()
            .is_some_and(|name| name.trim().is_empty() || name.chars().any(char::is_control))
        {
            return Err(CapabilityError::InvalidDescription("source name"));
        }
        if instance.get("type").and_then(Value::as_str) != Some(instance_type.as_str()) {
            return Err(CapabilityError::InvalidDescription(
                "instance type mismatch",
            ));
        }
        let description = Description::parse(&instance)?;
        if diagnostic
            .as_ref()
            .is_some_and(|value| value.is_empty() || value.chars().any(char::is_control))
        {
            return Err(CapabilityError::InvalidDescription(
                "recognition diagnostic",
            ));
        }
        // Stored admissions carry the text only. Recover the category from the
        // source document once, without interpreting a human-readable message.
        let diagnostic = diagnostic.map(|reason| {
            if matches!(
                super::recognize_device(key.clone(), &model, description),
                Err(CapabilityError::UnsupportedDevice)
            ) {
                SourceDiagnostic::UnsupportedDevice
            } else {
                SourceDiagnostic::Problem(reason)
            }
        });
        Ok(Self {
            key,
            model,
            name,
            instance_type,
            instance,
            diagnostic,
        })
    }

    pub(crate) fn is_group_instance(&self) -> bool {
        Description::parse(&self.instance)
            .expect("a source description has already been validated")
            .urn
            .standard("device", "light", 0x0000a001)
    }

    /// Count physical relay services before per-channel contract recognition.
    pub(crate) fn has_multiple_relay_services(&self) -> bool {
        Description::parse(&self.instance)
            .expect("a source description has already been validated")
            .services
            .iter()
            .filter(|service| super::relay::is_relay_service(service))
            .take(2)
            .count()
            > 1
    }

    pub(crate) fn heater_feedback(
        &self,
        property: super::PropertyBinding,
    ) -> Result<super::HeaterFeedbackBinding, CapabilityError> {
        super::patch::bhf::feedback_property(&Description::parse(&self.instance)?, property)
    }

    /// Re-run the current parser without changing the original source document.
    pub(crate) fn recognize(&self, group: bool) -> Result<SourceDescription, CapabilityError> {
        let parsed = if group {
            super::parse_group(self.key.clone(), &self.model, &self.instance)
        } else {
            parse_device_for_model(self.key.clone(), &self.model, &self.instance)
        };
        let mut source = self.clone();
        let native = match parsed {
            Ok(device) => {
                source.diagnostic = None;
                let native =
                    NativeDescription::new(self.model.clone(), self.instance_type.clone(), device)?;
                Some(native)
            }
            Err(CapabilityError::UnsupportedDevice) => {
                source.diagnostic = Some(SourceDiagnostic::UnsupportedDevice);
                None
            }
            Err(error @ CapabilityError::NoCapabilities(_))
            | Err(error @ CapabilityError::InvalidGroup("group light is missing or ambiguous")) => {
                source.diagnostic = Some(SourceDiagnostic::Problem(error.to_string()));
                None
            }
            Err(error) => return Err(error),
        };
        Ok(SourceDescription {
            raw: source,
            native,
        })
    }
}
