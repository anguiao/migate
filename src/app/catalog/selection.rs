use super::{Catalog, Device, FunctionInfo, State, kind};
use crate::device::{DeviceKey, Function, FunctionKey};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Operation {
    Power,
    Relay,
    SensorTarget,
    SensorSource,
}

impl Operation {
    fn supports(self, f: &FunctionInfo) -> bool {
        match self {
            Self::Power => f.on_off,
            Self::Relay => f.kind == kind::RELAY,
            Self::SensorTarget => f.kind == kind::AIR_CONDITIONER,
            Self::SensorSource => f.kind == kind::TEMPERATURE,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub id: String,
    pub name: String,
    pub insert: String,
    pub kinds: Vec<String>,
    pub state: Option<State>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Alias {
    pub did: String,
    pub owner: String,
    pub function: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SelectionError {
    UnknownDevice(String),
    UnknownFunction {
        did: String,
        function: String,
    },
    AmbiguousDevice(Vec<Candidate>),
    AmbiguousFunction(Vec<Candidate>),
    Alias(Alias),
    AccessDenied {
        did: String,
    },
    Unsupported {
        did: String,
        function: Option<String>,
        operation: Operation,
    },
}

/// The handle belongs to the exact instance selected before submitting work.
pub(crate) struct Selected {
    pub key: FunctionKey,
    pub function: Function,
}

impl Catalog {
    fn device_candidate(&self, d: &Device) -> Candidate {
        let mut kinds = Vec::new();
        for f in &d.functions {
            if !kinds.contains(&f.kind) {
                kinds.push(f.kind.clone());
            }
        }
        let use_name = !d.name.is_empty()
            && !self.aliases.contains_key(&d.name)
            && !self.devices.contains_key(&d.name)
            && self.names[&d.name].len() == 1;
        Candidate {
            id: d.did.clone(),
            name: d.name.clone(),
            insert: if use_name { &d.name } else { &d.did }.clone(),
            kinds,
            state: None,
        }
    }

    pub(crate) fn lookup(
        &self,
        selector: &str,
    ) -> Result<(&Device, Option<&Alias>), SelectionError> {
        if let Some(device) = self.devices.get(selector) {
            return Ok((device, None));
        }
        if let Some(alias) = self.aliases.get(selector) {
            return Ok((&self.devices[&alias.owner], Some(alias)));
        }
        match self.names.get(selector).map(Vec::as_slice) {
            None => Err(SelectionError::UnknownDevice(selector.into())),
            Some([did]) => Ok((&self.devices[did], None)),
            Some(dids) => Err(SelectionError::AmbiguousDevice(
                dids.iter()
                    .map(|did| self.device_candidate(&self.devices[did]))
                    .collect(),
            )),
        }
    }

    fn authorized(&self, d: &Device, operation: Operation) -> bool {
        operation == Operation::Power
            || self
                .access
                .configurable_devices
                .contains(&DeviceKey::new("xiaomi", &d.did))
    }

    fn operation_device(
        &self,
        selector: &str,
        operation: Operation,
    ) -> Result<&Device, SelectionError> {
        let (device, alias) = self.lookup(selector)?;
        if let Some(alias) = alias {
            return Err(SelectionError::Alias(alias.clone()));
        }
        if !device.functions.is_empty() && !self.authorized(device, operation) {
            return Err(SelectionError::AccessDenied {
                did: device.did.clone(),
            });
        }
        Ok(device)
    }

    pub(crate) fn device_candidates(&self, operation: Option<Operation>) -> Vec<Candidate> {
        self.devices
            .values()
            .filter(|d| {
                operation.is_none_or(|op| {
                    self.authorized(d, op) && d.functions.iter().any(|f| op.supports(f))
                })
            })
            .map(|d| self.device_candidate(d))
            .collect()
    }

    pub(crate) fn function_candidates(
        &self,
        selector: &str,
        operation: Operation,
    ) -> Result<Vec<Candidate>, SelectionError> {
        let device = self.operation_device(selector, operation)?;
        Ok(device
            .functions
            .iter()
            .filter(|f| operation.supports(f))
            .map(|f| device.candidate(f))
            .collect())
    }

    pub(crate) fn select(
        &self,
        selector: &str,
        function: Option<&str>,
        operation: Operation,
    ) -> Result<Selected, SelectionError> {
        let device = self.operation_device(selector, operation)?;
        let matches = if let Some(input) = function {
            if let Some(f) = device.functions.iter().find(|f| f.id == input) {
                vec![f]
            } else {
                device
                    .functions
                    .iter()
                    .filter(|f| f.name == input)
                    .collect()
            }
        } else {
            device
                .functions
                .iter()
                .filter(|f| operation.supports(f))
                .collect()
        };
        let selected = match matches.as_slice() {
            [f] if operation.supports(f) => f,
            [] if function.is_some() => {
                return Err(SelectionError::UnknownFunction {
                    did: device.did.clone(),
                    function: function.unwrap().into(),
                });
            }
            [] | [_] => {
                return Err(SelectionError::Unsupported {
                    did: device.did.clone(),
                    function: function.map(str::to_owned),
                    operation,
                });
            }
            _ => {
                return Err(SelectionError::AmbiguousFunction(
                    matches.iter().map(|f| device.candidate(f)).collect(),
                ));
            }
        };
        let key = FunctionKey::new(DeviceKey::new("xiaomi", &device.did), &selected.id);
        let function = super::super::installed_function(&self.current.entries, &key)
            .expect("catalog functions are installed");
        Ok(Selected { key, function })
    }
}

impl Device {
    fn candidate(&self, f: &FunctionInfo) -> Candidate {
        let use_name = !f.name.is_empty()
            && !self
                .functions
                .iter()
                .any(|other| other.id == f.name || (other.id != f.id && other.name == f.name));
        Candidate {
            id: f.id.clone(),
            name: f.name.clone(),
            insert: if use_name { &f.name } else { &f.id }.clone(),
            kinds: vec![f.kind.clone()],
            state: Some(f.state.clone()),
        }
    }
}
