//! Independent confirmation of native group relations.
//!
//! The home roster establishes ownership by catalog record DID. Group details
//! establish membership and the group DID used for control.

use crate::{
    configuration::{GroupRelation, Scope},
    xiaomi::mijia::{
        CloudCatalogDevice, CloudDeviceCatalog, CloudGroupMembership, CloudGroupStatus,
    },
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ConfirmedGroup {
    pub(super) membership: CloudGroupMembership,
    pub(super) scope: Scope,
    /// Outer catalog record this relation was read from, retained so a later
    /// present-but-failed record is never mistaken for a deleted group.
    pub(super) record_did: String,
    pub(super) model: String,
    pub(super) instance_type: Option<String>,
    /// Optional catalog name, retained as display metadata only.
    pub(super) name: Option<String>,
    /// Online observation from the same authoritative catalog record.
    pub(super) online: bool,
    /// A confirmed empty relation withdraws the endpoint and keeps its identity.
    pub(super) active: bool,
    pub(super) error: Option<String>,
}

impl ConfirmedGroup {
    pub(super) fn relation(&self) -> GroupRelation {
        GroupRelation {
            group_did: self.membership.group_did.clone(),
            record_did: self.record_did.clone(),
            model: self.model.clone(),
            instance_type: self.instance_type.clone(),
            is_physical: self.membership.is_physical,
            active: self.active,
            error: self.error.clone(),
            members: self.membership.members.clone(),
        }
    }
}

#[derive(Default, Debug, Eq, PartialEq)]
pub(super) struct RelationUpdate {
    pub(super) active: Vec<ConfirmedGroup>,
    pub(super) deactivated: Vec<ConfirmedGroup>,
    pub(super) errors: Vec<(String, String)>,
}

#[derive(Default)]
pub(super) struct Relations {
    groups: BTreeMap<String, ConfirmedGroup>,
}

impl Relations {
    pub(super) fn get(&self, did: &str) -> Option<&ConfirmedGroup> {
        self.groups.get(did)
    }

    pub(super) fn snapshot(&self) -> Vec<ConfirmedGroup> {
        self.groups.values().cloned().collect()
    }

    /// True while a native fetch still matches the latest confirmed relation.
    pub(super) fn matches_fetch(
        &self,
        group_did: &str,
        record_did: &str,
        model: &str,
        instance_type: &str,
    ) -> bool {
        self.groups.get(group_did).is_some_and(|group| {
            group.active
                && group.record_did == record_did
                && group.instance_type.as_deref() == Some(instance_type)
                && group.model == model
        })
    }

    pub(super) fn restored(scope: &Scope, relations: &[GroupRelation]) -> Self {
        Self {
            groups: relations
                .iter()
                .map(|relation| {
                    (
                        relation.group_did.clone(),
                        ConfirmedGroup {
                            membership: CloudGroupMembership {
                                group_did: relation.group_did.clone(),
                                members: relation.members.clone(),
                                is_physical: relation.is_physical,
                            },
                            scope: scope.clone(),
                            record_did: relation.record_did.clone(),
                            model: relation.model.clone(),
                            instance_type: relation.instance_type.clone(),
                            name: None,
                            online: false,
                            active: relation.active,
                            error: relation.error.clone(),
                        },
                    )
                })
                .collect(),
        }
    }

    pub(super) fn remove_departed(
        &mut self,
        scope: &Scope,
        home: &BTreeSet<String>,
    ) -> Vec<String> {
        self.groups
            .extract_if(.., |_, group| {
                &group.scope == scope && !home.contains(&group.record_did)
            })
            .map(|(did, _)| did)
            .collect()
    }

    /// Confirm memberships from the selected home's device details.
    pub(super) fn apply(&mut self, catalog: &CloudDeviceCatalog, scope: &Scope) -> RelationUpdate {
        self.groups.retain(|_, group| &group.scope == scope);
        let mut confirmations = BTreeMap::new();
        let mut records: BTreeMap<&str, &CloudCatalogDevice> = BTreeMap::new();
        for device in &catalog.devices {
            records.insert(device.did.as_str(), device);
            if let CloudGroupStatus::Confirmed(membership) = &device.group {
                confirmations.insert(membership.group_did.as_str(), (membership, device));
            }
        }
        let mut errors = Vec::new();
        let mut deactivated = Vec::new();
        for (&group_did, &(membership, record)) in &confirmations {
            let previous = self.groups.get(group_did);
            let empty = membership.members.is_empty();
            if empty && previous.is_none() {
                continue;
            }
            let nested = membership.members.iter().any(|did| {
                confirmations.contains_key(did.as_str()) || self.groups.contains_key(did)
            });
            let error = nested.then(|| "nested group members are not supported".to_owned());
            if let Some(error) = &error {
                errors.push((group_did.to_owned(), error.clone()));
            }
            let group = ConfirmedGroup {
                membership: membership.clone(),
                scope: scope.clone(),
                record_did: record.did.clone(),
                model: record.model.clone(),
                instance_type: record.instance_type.clone(),
                name: record.name.clone(),
                online: record.online,
                active: !empty && error.is_none(),
                error,
            };
            if !group.active && previous.is_some_and(|old| old.active) {
                deactivated.push(group.clone());
            }
            self.groups.insert(group_did.to_owned(), group);
        }
        for (group_did, group) in &mut self.groups {
            if confirmations.contains_key(group_did.as_str()) {
                continue;
            }
            // The home roster still lists this group. A missing detail record
            // or unreadable member list leaves its last membership in effect.
            if let Some(record) = records.get(group.record_did.as_str()) {
                group.model = record.model.clone();
                group.instance_type = record.instance_type.clone();
                group.name = record.name.clone();
                group.online = record.online;
            }
            let reason = "group membership is missing or invalid for a home device";
            group.error = Some(reason.into());
            errors.push((group_did.clone(), reason.into()));
        }
        RelationUpdate {
            active: self
                .groups
                .values()
                .filter(|group| group.active)
                .cloned()
                .collect(),
            deactivated,
            errors,
        }
    }
}
