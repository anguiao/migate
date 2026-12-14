//! One read-only projection per management request.
mod issues;
pub(crate) mod kind;
mod selection;
mod state;

use super::{App, ConfigurationAccess, EffectiveConfiguration};
use crate::{
    device::{Availability, Capability, FunctionKey, FunctionKind, FunctionSnapshot, RelayMode},
    xiaomi::{adapter::AdapterStatus, capability::SourceDiagnostic},
};
pub use selection::{Alias, Candidate, Operation, SelectionError};
use serde::{Deserialize, Serialize};
pub use state::State;
use std::{collections::BTreeMap, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Available,
    Unavailable,
    Initializing,
    Pending,
    NotPublished,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Issue {
    Unavailable(String),
    Pending(String),
    Recognition {
        target: Option<String>,
        reason: String,
    },
    Publication(String),
    Read(String),
    Sync(String),
    Mapping(String),
    Battery(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FunctionInfo {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub on_off: bool,
    pub state: State,
    pub hidden: Option<Hidden>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Hidden {
    GroupMember(Vec<String>),
    Wireless,
    AwaitingMode,
    PublicationPending,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub did: String,
    pub name: String,
    pub status: Status,
    pub unsupported: bool,
    pub issues: Vec<Issue>,
    pub published: bool,
    pub functions: Vec<FunctionInfo>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    pub total: usize,
    pub available: usize,
    pub unavailable: usize,
    pub initializing: usize,
    pub pending: usize,
    pub not_published: usize,
    pub issues: usize,
}
impl Counts {
    pub(crate) fn include(&mut self, device: &Device) {
        self.total += 1;
        self.issues += usize::from(!device.issues.is_empty());
        match device.status {
            Status::Available => self.available += 1,
            Status::Unavailable => self.unavailable += 1,
            Status::Initializing => self.initializing += 1,
            Status::Pending => self.pending += 1,
            Status::NotPublished => self.not_published += 1,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DeviceList {
    pub devices: Vec<Device>,
    pub counts: Counts,
}

pub(crate) struct FunctionObservation {
    pub snapshot: FunctionSnapshot,
    pub mapping_issue: Option<&'static str>,
}

pub(crate) struct Catalog {
    pub(crate) observations: BTreeMap<FunctionKey, FunctionObservation>,
    pub(crate) current: Rc<EffectiveConfiguration>,
    pub(crate) diagnostics: AdapterStatus,
    pub(crate) access: ConfigurationAccess,
    devices: BTreeMap<String, Device>,
    aliases: BTreeMap<String, Alias>,
    names: BTreeMap<String, Vec<String>>,
}

impl Catalog {
    pub(crate) fn new(app: &App) -> Self {
        Self::capture(app, false)
    }

    pub(crate) fn for_details(app: &App) -> Self {
        Self::capture(app, true)
    }

    fn capture(app: &App, retain_observations: bool) -> Self {
        let mut observations = BTreeMap::new();
        let current = app.current();
        let access = app.configuration_access(&current);
        let diagnostics = app.diagnostics();
        let metadata = app.source.catalog_metadata(&current.configuration);
        let mut devices = BTreeMap::new();
        let mut aliases = BTreeMap::new();
        for split in metadata.splits {
            aliases.insert(
                split.did.clone(),
                Alias {
                    did: split.did,
                    owner: split.parent_did,
                    function: Some(format!("relay:{}", split.siid)),
                },
            );
        }
        for (owner, did) in &metadata.groups {
            if did != owner {
                aliases.insert(
                    did.clone(),
                    Alias {
                        did: did.clone(),
                        owner: owner.clone(),
                        function: None,
                    },
                );
            }
        }
        for (did, name) in &metadata.names {
            devices.insert(did.clone(), Device::new(did, name.as_deref()));
        }
        for raw in &current.configuration.descriptions {
            if !access.descriptions.contains(&raw.key) {
                continue;
            }
            let d = devices
                .entry(raw.key.id.clone())
                .or_insert_with(|| Device::new(&raw.key.id, raw.name.as_deref()));
            match &raw.diagnostic {
                Some(SourceDiagnostic::UnsupportedDevice) => d.unsupported = true,
                Some(SourceDiagnostic::Problem(reason)) => {
                    d.issue(Issue::Recognition {
                        target: None,
                        reason: reason.clone(),
                    });
                }
                None => {}
            }
        }
        for did in metadata.groups.keys() {
            let d = devices
                .entry(did.clone())
                .or_insert_with(|| Device::new(did, None));
            if let Some(group) = current.derived.groups.get(did) {
                if let Some(error) = &group.error {
                    d.issues.push(Issue::Publication(error.clone()));
                } else if !group.active {
                    d.issues
                        .push(Issue::Publication("confirmed empty relation".into()));
                } else if group.instance_type.is_none() {
                    d.issues
                        .push(Issue::Publication("missing group instance type".into()));
                }
                if current
                    .derived
                    .member_issues
                    .get(did)
                    .is_some_and(|issues| {
                        issues
                            .iter()
                            .any(|issue| access.can_view_group_issue(issue))
                    })
                {
                    d.issues
                        .push(Issue::Publication("unresolved group members".into()));
                }
            }
        }
        for pending in &diagnostics.pending {
            let Some(d) = devices.get_mut(&pending.did) else {
                continue;
            };
            d.name = pending.name.clone();
            d.status = Status::Pending;
            for reason in &pending.preparation {
                d.issue(Issue::Pending(reason.clone()));
            }
        }
        // A retained identity (including an unpublished group) owns its saved
        // name. Never use a reservation to admit an otherwise invisible DID.
        for identity in &current.configuration.devices {
            if (access.descriptions.contains(&identity.key)
                || access.groups.contains(&identity.key.id))
                && let Some(device) = devices.get_mut(&identity.key.id)
            {
                device.name.clone_from(&identity.label);
            }
        }
        for entry in &current.entries {
            let physical = &entry.physical;
            let key = physical.key();
            if !access.descriptions.contains(key) {
                continue;
            }
            let d = devices
                .entry(key.id.clone())
                .or_insert_with(|| Device::new(&key.id, None));
            d.name = physical.label();
            d.status = match physical.availability() {
                Availability::Available => Status::Available,
                Availability::Initializing => Status::Initializing,
                Availability::Unavailable(reason) => {
                    d.issues.push(Issue::Unavailable(reason));
                    Status::Unavailable
                }
            };
            d.published = current.derived.published.contains(key);
            for issue in entry.native.device().recognition().diagnostics() {
                d.issue(Issue::Recognition {
                    target: Some(issue.target().into()),
                    reason: issue.reason().into(),
                });
            }
            let diagnostic = diagnostics.device(&d.did);
            for f in physical.functions() {
                let description = f.description();
                let snapshot = f.snapshot();
                let key = f.function_key();
                let mut name = description.label.clone();
                let hidden = if description.kind == FunctionKind::Relay {
                    let channel = current.configuration.relay_channels.iter().find(|channel| {
                        channel.key == *key
                            && Some(&channel.scope) == current.configuration.scope.as_ref()
                    });
                    if let Some(channel) = channel {
                        name = channel.label.clone();
                    }
                    if current.derived.published_relays.contains(key) {
                        d.published = true;
                        None
                    } else {
                        Some(
                            match snapshot
                                .relay_mode()
                                .or_else(|| channel.and_then(|c| c.mode))
                            {
                                Some(RelayMode::Wireless) => Hidden::Wireless,
                                Some(RelayMode::Wired) => Hidden::PublicationPending,
                                None => Hidden::AwaitingMode,
                            },
                        )
                    }
                } else {
                    current.derived.memberships.get(key).map(|groups| {
                        Hidden::GroupMember(
                            groups
                                .iter()
                                .filter(|id| access.groups.contains(*id))
                                .cloned()
                                .collect(),
                        )
                    })
                };
                let mapping_issue =
                    crate::matter::measurement_mapping_issue(description.kind, &snapshot);
                if let Some(reason) = mapping_issue {
                    d.issue(Issue::Mapping(reason.into()));
                }
                let retained =
                    diagnostic.is_some_and(|status| status.retained_sensors.contains(&key.id));
                let (kind, state) = state::capture(description, &snapshot, retained);
                if retain_observations {
                    observations.insert(
                        key.clone(),
                        FunctionObservation {
                            snapshot,
                            mapping_issue,
                        },
                    );
                }
                d.functions.push(FunctionInfo {
                    id: key.id.clone(),
                    name,
                    kind: kind.into(),
                    state,
                    on_off: description.capabilities().contains(&Capability::OnOff),
                    hidden,
                });
            }
        }
        for diagnostic in &diagnostics.devices {
            if let Some(device) = devices.get_mut(&diagnostic.did) {
                device.collect_issues(&diagnostic.communication);
            }
        }
        for alias in aliases.keys() {
            devices.remove(alias);
        }
        aliases.retain(|_, alias| devices.contains_key(&alias.owner));
        let mut names = BTreeMap::<String, Vec<String>>::new();
        for d in devices.values_mut() {
            if d.status == Status::NotPublished && !d.unsupported && d.issues.is_empty() {
                d.status = Status::Pending;
                d.issues
                    .push(Issue::Pending("awaiting a usable description".into()));
            }
            names.entry(d.name.clone()).or_default().push(d.did.clone());
        }
        Self {
            observations,
            current,
            diagnostics,
            access,
            devices,
            aliases,
            names,
        }
    }

    pub(crate) fn into_devices(self) -> impl Iterator<Item = Device> {
        self.devices.into_values()
    }

    pub(crate) fn list(&self, query: Option<&str>, kind: Option<&str>, issues: bool) -> DeviceList {
        let mut list = DeviceList::default();
        for d in self.devices.values().filter(|d| {
            (!issues || !d.issues.is_empty())
                && query.is_none_or(|q| d.name.contains(q) || d.did.contains(q))
                && kind.is_none_or(|k| d.functions.iter().any(|f| f.kind == k))
        }) {
            list.counts.include(d);
            list.devices.push(d.clone());
        }
        list
    }
}

impl Device {
    fn new(did: &str, name: Option<&str>) -> Self {
        Self {
            did: did.into(),
            name: name.unwrap_or(did).into(),
            status: Status::NotPublished,
            unsupported: false,
            issues: Vec::new(),
            published: false,
            functions: Vec::new(),
        }
    }
}
#[cfg(test)]
mod tests;
