//! Latest home facts and descriptions, kept apart from installed configuration.

use super::{
    relations::{ConfirmedGroup, RelationUpdate, Relations},
    state::{Backoff, Lifetime},
    work::DeviceWork,
};
use crate::{
    configuration::{CommittedConfiguration, Scope, SplitDevice},
    xiaomi::{
        capability::SourceDescription,
        catalog,
        cloud::CloudError,
        discovery::DiscoverySnapshot,
        mijia::{CloudDeviceCatalog, CloudDeviceInfo, OwnedHome},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    time::Duration,
};

pub(super) struct Directory {
    pub(super) scope: Option<Scope>,
    pub(super) devices: BTreeMap<String, DeviceSlot>,
    relations: Relations,
    split_devices: Vec<SplitDevice>,
    rematch_homes: Vec<OwnedHome>,
    /// Reserved identities can fail planning after their source slots are withdrawn.
    planning_problems: BTreeMap<String, PlanningProblem>,
    scope_valid: bool,
    problem: Option<String>,
    sync_not_before: Option<Duration>,
    sync_backoff: Backoff,
}

pub(super) struct HomeUpdate {
    pub(super) removed: Vec<String>,
    pub(super) membership_changed: bool,
}

pub(super) struct PlanningProblem {
    /// A committed label is retained only for the current home.
    pub(super) committed_name: Option<String>,
    pub(super) reason: String,
}

impl Directory {
    pub(super) fn restored(
        scope: Option<Scope>,
        relations: Relations,
        split_devices: Vec<SplitDevice>,
    ) -> Self {
        Self {
            scope,
            devices: BTreeMap::new(),
            relations,
            split_devices,
            rematch_homes: Vec::new(),
            planning_problems: BTreeMap::new(),
            scope_valid: false,
            problem: None,
            sync_not_before: None,
            sync_backoff: Backoff::new(1, 30),
        }
    }

    pub(super) fn restore_admissions(&mut self, scope: Scope, saved: &CommittedConfiguration) {
        self.relations = Relations::restored(&scope, &saved.groups);
        self.split_devices.clone_from(&saved.split_devices);
        self.scope = Some(scope);
        for (raw, native) in saved.admissions() {
            if saved.is_split_alias(&raw.key) {
                continue;
            }
            let group = self.group(&raw.key.id).is_some();
            let slot = self.devices.entry(raw.key.id.clone()).or_default();
            let description = match raw.recognize(group) {
                Ok(description) => description,
                Err(error) => {
                    slot.description_failed(DescriptionProblem {
                        operation: DescriptionOperation::RecognizeStored,
                        target: Some((raw.model.clone(), raw.instance_type.clone())),
                        reason: error.to_string(),
                    });
                    SourceDescription {
                        raw: raw.clone(),
                        native: native.cloned(),
                    }
                }
            };
            slot.latest_description = Some(description);
        }
    }

    pub(super) fn remember_rematch(&mut self, homes: Vec<OwnedHome>) {
        self.rematch_homes = homes;
    }

    pub(super) fn ready_to_rebind(&self, snapshot: &DiscoverySnapshot) -> bool {
        self.scope_valid
            && self.scope.as_ref().is_some_and(|scope| {
                catalog::select_unique_local_home(snapshot, &self.rematch_homes, &scope.uid)
                    .is_ok_and(|home| home.home_id == scope.home_id)
            })
            && self.devices.values().all(|slot| slot.loading.is_none())
    }

    pub(super) fn discard_rematch(&mut self) {
        self.scope = None;
        self.invalidate_scope();
        self.rematch_homes.clear();
        self.split_devices.clear();
        self.relations = Relations::default();
        self.planning_problems.clear();
        for slot in std::mem::take(&mut self.devices).into_values() {
            if let Some(loading) = slot.loading {
                loading.life.close();
            }
        }
    }

    /// Establish the latest complete home before retiring its withdrawn sources.
    pub(super) fn select_home(
        &mut self,
        scope: Scope,
        split_devices: Vec<SplitDevice>,
        members: &BTreeSet<String>,
    ) -> HomeUpdate {
        let scope_changed = self.scope.as_ref().is_some_and(|old| old != &scope);
        let membership_changed = self
            .devices
            .iter()
            .filter(|(did, _)| self.group(did).is_none())
            .map(|(did, _)| did)
            .ne(members.iter());
        let removed = self
            .devices
            .iter()
            .filter(|(did, _)| {
                scope_changed || (self.group(did).is_none() && !members.contains(*did))
            })
            .map(|(did, _)| did.clone())
            .collect();
        if self.scope.as_ref() != Some(&scope) {
            self.planning_problems.clear();
        }
        self.scope = Some(scope);
        self.split_devices = split_devices;
        HomeUpdate {
            removed,
            membership_changed,
        }
    }

    pub(super) fn confirm_members(
        &mut self,
        members: &BTreeSet<String>,
        mut infos: BTreeMap<String, CloudDeviceInfo>,
        catalog: Option<&CloudDeviceCatalog>,
    ) {
        for did in members {
            let is_group = self.group(did).is_some();
            let slot = self.devices.entry(did.clone()).or_default();
            if !is_group {
                slot.confirmed = true;
                slot.cloud_access = infos.remove(did);
                if slot.cloud_access.is_some() {
                    slot.cloud_forbidden = false;
                }
            }
        }
        if let Some(catalog) = catalog {
            for record in &catalog.devices {
                if members.contains(&record.did) {
                    let slot = self.devices.get_mut(&record.did).unwrap();
                    slot.update_description_name(&record.name);
                    slot.catalog_name.clone_from(&record.name);
                }
            }
        }
        self.confirm_scope();
    }

    pub(super) fn remove_source(&mut self, did: &str) -> Option<DeviceSlot> {
        let slot = self.devices.remove(did);
        if slot.is_some() {
            self.planning_problems.remove(did);
        }
        slot
    }

    pub(super) fn planning_problems(&self) -> &BTreeMap<String, PlanningProblem> {
        &self.planning_problems
    }

    pub(super) fn planning_failed(
        &mut self,
        did: &str,
        committed_name: Option<String>,
        reason: String,
    ) {
        self.planning_problems.insert(
            did.to_owned(),
            PlanningProblem {
                committed_name,
                reason,
            },
        );
    }

    pub(super) fn planned(&mut self) -> bool {
        let changed = !self.planning_problems.is_empty();
        self.planning_problems.clear();
        changed
    }

    pub(super) fn invalidate_scope(&mut self) {
        self.scope_valid = false;
    }

    pub(super) fn confirm_scope(&mut self) {
        self.scope_valid = true;
    }

    pub(super) fn scope_valid(&self) -> bool {
        self.scope_valid
    }

    pub(super) fn split_devices(&self) -> &[SplitDevice] {
        &self.split_devices
    }

    pub(super) fn set_split_devices(&mut self, split_devices: Vec<SplitDevice>) {
        self.split_devices = split_devices;
    }

    pub(super) fn group(&self, did: &str) -> Option<&ConfirmedGroup> {
        self.relations
            .get(did)
            .filter(|group| self.scope.as_ref() == Some(&group.scope))
    }

    pub(super) fn description_target(&self, did: &str) -> Option<(String, String)> {
        if let Some(group) = self.group(did) {
            group
                .instance_type
                .as_ref()
                .map(|urn| (group.model.clone(), urn.clone()))
        } else {
            self.devices
                .get(did)?
                .cloud_access
                .as_ref()
                .map(|access| (access.model.clone(), access.instance_type.clone()))
        }
    }

    pub(super) fn confirmed_groups(&self) -> Vec<ConfirmedGroup> {
        self.relations.snapshot()
    }

    pub(super) fn remove_departed_groups(
        &mut self,
        scope: &Scope,
        home: &BTreeSet<String>,
    ) -> Vec<String> {
        self.relations.remove_departed(scope, home)
    }

    pub(super) fn confirm_catalog(
        &mut self,
        catalog: &CloudDeviceCatalog,
        scope: &Scope,
    ) -> RelationUpdate {
        self.relations.apply(catalog, scope)
    }

    pub(super) fn matches_group_fetch(
        &self,
        group_did: &str,
        record_did: &str,
        model: &str,
        instance_type: &str,
    ) -> bool {
        self.relations
            .matches_fetch(group_did, record_did, model, instance_type)
    }

    /// Confirm access metadata without replacing the committed group graph.
    pub(super) fn confirm_group(&mut self, group: &ConfirmedGroup) -> Option<Rc<Lifetime>> {
        let did = &group.membership.group_did;
        let slot = self.devices.entry(did.clone()).or_default();
        slot.update_description_name(&group.name);
        // A retained relation with a read error cannot establish admission.
        if group.error.is_none() {
            slot.confirmed = true;
            slot.cloud_forbidden = false;
        }
        slot.cloud_access = group
            .instance_type
            .as_ref()
            .map(|instance_type| CloudDeviceInfo {
                did: did.clone(),
                model: group.model.clone(),
                instance_type: instance_type.clone(),
                online: group.online,
                lan: crate::xiaomi::mijia::LanCredentials::NotIp,
            });
        let target = group
            .instance_type
            .as_ref()
            .map(|urn| (group.model.clone(), urn.clone()));
        slot.retarget_loading(&target)
    }

    pub(super) fn accept_description(&mut self, did: &str, mut description: SourceDescription) {
        if let Some(slot) = self.devices.get_mut(did) {
            if slot.catalog_name.is_some() {
                description.raw.name.clone_from(&slot.catalog_name);
            }
            slot.latest_description = Some(description);
            slot.description_problems.clear();
        }
    }

    pub(super) fn forbid_cloud_access(&mut self, did: &str) -> bool {
        let Some(slot) = self.devices.get_mut(did) else {
            return false;
        };
        slot.online_check = None;
        !std::mem::replace(&mut slot.cloud_forbidden, true)
    }

    pub(super) fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    pub(super) fn catalog_result(&mut self, problem: Option<String>) -> bool {
        if self.problem == problem {
            return false;
        }
        self.problem = problem;
        true
    }

    pub(super) fn sync_deadline(&self) -> Option<Duration> {
        self.sync_not_before
    }

    pub(super) fn begin_sync(&mut self) {
        self.sync_not_before = None;
        // A full sync covers earlier rejections, but not ones received during the fetch.
        for slot in self.devices.values_mut() {
            slot.online_check = None;
        }
    }

    pub(super) fn sync_failed(&mut self, now: Duration) -> Duration {
        let due = now + self.sync_backoff.failed();
        self.sync_not_before = Some(due);
        due
    }

    pub(super) fn retry_deadline(&mut self, now: Duration) -> Duration {
        self.sync_not_before
            .unwrap_or_else(|| self.sync_failed(now))
    }

    pub(super) fn reset_sync(&mut self) {
        self.sync_not_before = None;
        self.sync_backoff = Backoff::new(1, 30);
    }
}

/// Directory facts and the optional serving native runtime for one home member.
#[derive(Default)]
pub(super) struct DeviceSlot {
    /// Latest complete source fact and its recognition result, retained while
    /// a replacement description or its configuration commit is pending.
    pub(super) latest_description: Option<SourceDescription>,
    pub(super) description_problems: Vec<DescriptionProblem>,
    pub(super) confirmed: bool,
    /// A name from the selected home's device catalog.
    pub(super) catalog_name: Option<String>,
    /// The installed native runtime; native control and subscriptions live here.
    pub(super) work: Option<Rc<DeviceWork>>,
    pub(super) cloud_access: Option<CloudDeviceInfo>,
    pub(super) cloud_forbidden: bool,
    /// The rejection that triggered a pending or in-flight online check.
    pub(super) online_check: Option<Rc<CloudError>>,
    /// The one in-flight directory load and the model/URN target it may
    /// apply. `None` target is a genuine first read without metadata facts.
    pub(super) loading: Option<Loading>,
    pub(super) routing_history: Option<super::routing::DeviceHistory>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DescriptionOperation {
    Load,
    RecognizeStored,
}

#[derive(Clone, Debug)]
pub(super) struct DescriptionProblem {
    pub(super) operation: DescriptionOperation,
    pub(super) target: Option<(String, String)>,
    pub(super) reason: String,
}

impl std::fmt::Display for DescriptionProblem {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let operation = match self.operation {
            DescriptionOperation::Load => "read description",
            DescriptionOperation::RecognizeStored => "recognize stored description",
        };
        match &self.target {
            Some((model, urn)) => write!(formatter, "{operation} {model} ({urn}): {}", self.reason),
            None => write!(formatter, "{operation}: {}", self.reason),
        }
    }
}

#[derive(Clone)]
pub(super) struct Loading {
    pub(super) life: Rc<Lifetime>,
    pub(super) target: Option<(String, String)>,
}
impl DeviceSlot {
    /// A new state notification or permission rejection supersedes the query.
    pub(super) fn finish_online_check(&mut self, check: &Rc<CloudError>) -> bool {
        self.online_check
            .take_if(|current| Rc::ptr_eq(current, check))
            .is_some()
            && !self.cloud_forbidden
    }

    fn update_description_name(&mut self, name: &Option<String>) {
        if name.is_some()
            && let Some(source) = &mut self.latest_description
        {
            source.raw.name.clone_from(name);
        }
    }

    pub(super) fn description_failed(&mut self, problem: DescriptionProblem) {
        self.description_problems
            .retain(|old| old.operation != problem.operation);
        self.description_problems.push(problem);
    }

    pub(super) fn description_problem(&self) -> Option<String> {
        (!self.description_problems.is_empty()).then(|| {
            self.description_problems
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
        })
    }

    /// Retire a load aimed at an older target; online changes keep it.
    pub(super) fn retarget_loading(
        &mut self,
        target: &Option<(String, String)>,
    ) -> Option<Rc<Lifetime>> {
        if self
            .loading
            .as_ref()
            .is_some_and(|loading| &loading.target != target)
        {
            self.loading.take().map(|loading| loading.life)
        } else {
            None
        }
    }
    pub(super) fn start_loading(&mut self, target: Option<(String, String)>) -> Rc<Lifetime> {
        debug_assert!(self.loading.is_none());
        let life = Rc::new(Lifetime::default());
        self.loading = Some(Loading {
            life: life.clone(),
            target,
        });
        life
    }
    pub(super) fn loading_is(&self, life: &Rc<Lifetime>) -> bool {
        self.loading
            .as_ref()
            .is_some_and(|loading| Rc::ptr_eq(&loading.life, life))
    }
    /// Finish this exact load once; a superseded load is left untouched.
    pub(super) fn finish_loading(&mut self, life: &Rc<Lifetime>) -> bool {
        if self.loading_is(life) {
            self.loading = None;
            true
        } else {
            false
        }
    }
    /// A directory description read is needed only when the latest valid
    /// fact is missing or its metadata differs from the current access facts.
    pub(super) fn needs_description(&self) -> bool {
        if self.loading.is_some() {
            return false;
        }
        let Some(source) = &self.latest_description else {
            return true;
        };
        self.cloud_access.as_ref().is_some_and(|access| {
            access.model != source.raw.model || access.instance_type != source.raw.instance_type
        })
    }
}
