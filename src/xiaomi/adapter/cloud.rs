use super::{model::AdapterError, routing::CloudPath, state::Context};
use crate::{
    configuration::{Scope, Withdrawal},
    device::DeviceKey,
    xiaomi::{
        auth::{AuthenticationState, FailureReason},
        catalog::{self, CatalogError},
        cloud::{CloudClient, CloudError},
        discovery::Discovery,
        mijia::{CloudDeviceInfo, CloudGroupStatus, OwnedHome},
    },
};
use futures_lite::future;
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    time::Duration,
};

pub(super) const MEMBER_INTERVAL: Duration = Duration::from_secs(300);
pub(super) async fn run(
    cloud: &CloudClient,
    discovery: &Discovery,
    context: Rc<Context>,
) -> Result<(), AdapterError> {
    let mut due = context.clock.now();
    let mut synced_home = None;
    loop {
        let listener = context.sync_changed.listen();
        let floor = context.directory.borrow().sync_deadline();
        if let Some(floor) = floor
            && context.clock.now() < floor
        {
            future::or(context.clock.wait_until(floor), async {
                listener.await;
            })
            .await;
            continue;
        }
        if !context.sync_requested.replace(false) && context.clock.now() < due {
            if let Some(home) = &synced_home {
                context.check_online(home).await;
            }
            future::or(context.clock.wait_until(due), async {
                listener.await;
            })
            .await;
            continue;
        }
        context.directory.borrow_mut().begin_sync();
        if context.mijia_path().is_none() {
            let credentials = context.credentials_changed.listen();
            future::or(
                async {
                    listener.await;
                },
                async {
                    credentials.await;
                },
            )
            .await;
            continue;
        }
        let credentials = context.credentials.borrow().record().cloned();
        let Some(credentials) = credentials else {
            continue;
        };
        let Some(path) = context.mijia_path() else {
            continue;
        };
        context.ready.finish(Ok(()));
        let token = &path;
        if !context.current_mijia(token) {
            context.reload_credentials();
            continue;
        }
        let Some(homes) = future::or(
            async {
                context.mijia_retired(token).await;
                None
            },
            async { Some(context.mijia.get_owned_homes(&token.session).await) },
        )
        .await
        else {
            context.reload_credentials();
            context.request_sync();
            continue;
        };
        if !context.current_mijia(token) {
            continue;
        }
        let saved = context.configuration.borrow().clone();
        let homes = match homes {
            Ok(homes) => homes,
            Err(error) => {
                context.cloud_error(token, None, &error);
                context.discard_rematch();
                context.set_catalog_problem(Some(error.to_string()));
                if !error.is_unauthorized() {
                    context.mijia_authentication(AuthenticationState::Unavailable(
                        FailureReason::Cloud(error),
                    ));
                }
                due = context
                    .directory
                    .borrow_mut()
                    .retry_deadline(context.clock.now());
                continue;
            }
        };
        let identity_failure = match homes.uid.as_deref() {
            None => Some(FailureReason::CannotDetermineAccountIdentity),
            Some(uid) if uid != credentials.uid => Some(FailureReason::AccountIdentityMismatch),
            _ => None,
        };
        if let Some(reason) = identity_failure {
            context.discard_rematch();
            if !saved.waiting_for_home && matches!(reason, FailureReason::AccountIdentityMismatch) {
                context.invalidate_lan_scope()?;
            }
            context.set_catalog_problem(Some(reason.to_string()));
            context.mijia_authentication(AuthenticationState::Unavailable(reason));
            context.directory.borrow_mut().invalidate_scope();
            context.update_all_availability();
            context.update_routing("cloud account identity invalidated");
            context.changed.notify(usize::MAX);
            context.stage();
            due = context.clock.now() + MEMBER_INTERVAL;
            continue;
        }
        context.mijia_authentication(AuthenticationState::Authenticated);
        let bound = saved
            .scope
            .clone()
            .or_else(|| context.directory.borrow().scope.clone());
        let selected = if saved.waiting_for_home {
            catalog::select_unique_local_home(&discovery.snapshot(), &homes.homes, &credentials.uid)
                .cloned()
        } else if let Some(scope) = &bound {
            if scope.uid != credentials.uid {
                Err(CatalogError::InvalidScope)
            } else {
                catalog::current_home(&homes.homes, scope)
            }
        } else {
            catalog::select_local_home(&discovery.snapshot(), &homes.homes, &credentials.uid)
        };
        let home = match selected {
            Ok(home) => home,
            Err(error) => {
                context.discard_rematch();
                if matches!(error, CatalogError::InvalidScope) {
                    context.invalidate_lan_scope()?;
                }
                context.set_catalog_problem(Some(error.to_string()));
                context.directory.borrow_mut().invalidate_scope();
                context.update_all_availability();
                context.update_routing("cloud home scope invalidated");
                due = context.sync_failed();
                continue;
            }
        };
        let scope = Scope {
            uid: home.uid.clone(),
            home_id: home.home_id.clone(),
        };
        let home_members = home.dids.iter().cloned().collect::<BTreeSet<_>>();
        if saved.waiting_for_home {
            let mut directory = context.directory.borrow_mut();
            if directory.scope.as_ref().is_some_and(|live| live != &scope) {
                directory.discard_rematch();
            }
            if saved.scope.as_ref() == Some(&scope) {
                directory.restore_admissions(scope.clone(), &saved);
            } else {
                directory.invalidate_scope();
            }
        }
        let expected_scope = context.directory.borrow().scope.clone();
        context.remove_departed_members(&scope, &home_members)?;
        let path = context
            .mijia_path()
            .expect("the selected Mijia session is current");
        let token = &path;
        // Classify split aliases before creating slots or requesting any
        // device description. A failed catalog retains the last known split
        // relations and only previously discovered physical candidates.
        let Some(result) = future::or(
            async {
                context.mijia_retired(token).await;
                None
            },
            async { Some(context.mijia.get_home_catalog(&token.session, &home).await) },
        )
        .await
        else {
            context.reload_credentials();
            context.request_sync();
            continue;
        };
        if !context.current_mijia(token) || context.directory.borrow().scope != expected_scope {
            continue;
        }
        let mut catalog_problem = None;
        let catalog = match result {
            Ok(catalog) => {
                let live = context.directory.borrow();
                let known_splits = if live.scope.as_ref() == Some(&scope) {
                    live.split_devices()
                } else {
                    &[]
                };
                match super::splits::selected(&catalog, known_splits) {
                    Ok(splits) => Some((catalog, splits)),
                    Err(reason) => {
                        log::warn!(
                            "Panel split catalog read failed; keeping confirmed relations: {reason}"
                        );
                        catalog_problem = Some(reason.to_owned());
                        None
                    }
                }
            }
            Err(error) => {
                log::warn!("Device catalog read failed; keeping confirmed relations: {error}");
                catalog_problem = Some(error.to_string());
                if error.is_unauthorized() {
                    context.cloud_error(token, None, &error);
                }
                None
            }
        };
        if context.configuration.borrow().waiting_for_home && catalog.is_none() {
            context.discard_rematch();
            context.set_catalog_problem(catalog_problem);
            due = context
                .directory
                .borrow_mut()
                .retry_deadline(context.clock.now());
            continue;
        }
        let splits = if let Some((_, splits)) = &catalog {
            splits.clone()
        } else if expected_scope.as_ref() == Some(&scope) {
            context.directory.borrow().split_devices().to_vec()
        } else {
            Vec::new()
        };
        let aliases: BTreeSet<_> = match &catalog {
            Some((catalog, _)) => catalog
                .devices
                .iter()
                .filter(|record| record.split.is_some())
                .map(|record| record.did.as_str())
                .collect(),
            None => splits.iter().map(|split| split.did.as_str()).collect(),
        };
        // A confirmed empty group can be deactivated before access details arrive.
        let relation_update = catalog.as_ref().map(|(catalog, _)| {
            context
                .directory
                .borrow_mut()
                .confirm_catalog(catalog, &scope)
        });
        if expected_scope.as_ref() == Some(&scope)
            && let Some(update) = &relation_update
        {
            let mut withdrawals = {
                let live = context.directory.borrow();
                let current = context.configuration.borrow();
                aliases
                    .iter()
                    .map(|did| DeviceKey::new("xiaomi", *did))
                    .filter(|key| {
                        live.devices.contains_key(&key.id)
                            || current.scope.as_ref() == Some(&scope)
                                && (current.device(key).is_some() || current.admitted(key))
                    })
                    .map(|key| (key, Withdrawal::Removed))
                    .collect::<BTreeMap<_, _>>()
            };
            withdrawals.extend(update.deactivated.iter().map(|group| {
                (
                    DeviceKey::new("xiaomi", &group.membership.group_did),
                    Withdrawal::Deactivated(group.relation()),
                )
            }));
            context.withdraw(withdrawals, None)?;
        }
        let mut members = home_members;
        let requested = {
            let live = context.directory.borrow();
            members.retain(|did| {
                !aliases.contains(did.as_str())
                    && (catalog.is_some() || live.devices.contains_key(did))
            });
            for group in live.confirmed_groups() {
                members.remove(&group.record_did);
                members.remove(&group.membership.group_did);
            }
            if let Some((catalog, _)) = &catalog {
                for record in &catalog.devices {
                    if matches!(record.group, CloudGroupStatus::Confirmed(_))
                        || crate::xiaomi::capability::is_light_group(&record.did, &record.model)
                    {
                        members.remove(&record.did);
                    }
                }
            }
            live.devices
                .iter()
                .filter(|(did, slot)| {
                    members.contains(*did)
                        && (slot.work.is_some() || slot.latest_description.is_some())
                })
                .map(|(did, _)| did.clone())
                .collect::<Vec<_>>()
        };
        let Some(infos) = context.home_device_info(token, &home, &requested).await else {
            context.reload_credentials();
            context.request_sync();
            continue;
        };
        if !context.current_mijia(token) || context.directory.borrow().scope != expected_scope {
            continue;
        }
        let infos = match infos {
            Ok(infos) => infos,
            Err(error) => {
                context.cloud_error(token, None, &error);
                context.discard_rematch();
                context.set_catalog_problem(Some(error.to_string()));
                due = context
                    .directory
                    .borrow_mut()
                    .retry_deadline(context.clock.now());
                continue;
            }
        };
        // The complete publication transaction persists the scope.
        let update = context
            .directory
            .borrow_mut()
            .select_home(scope.clone(), splits, &members);
        context.lan_scope_invalid.set(false);
        context.stage();
        for did in update.removed {
            context.remove_source_slot(&did);
        }
        context.directory.borrow_mut().confirm_members(
            &members,
            infos,
            catalog.as_ref().map(|(catalog, _)| catalog),
        );
        if context.configuration.borrow().waiting_for_home {
            context.directory.borrow_mut().remember_rematch(homes.homes);
        }
        context.mijia_authentication(AuthenticationState::Authenticated);
        context.credentials.borrow_mut().resume_http();
        if catalog.is_some() {
            context.directory.borrow_mut().reset_sync();
        }
        context.update_all_availability();
        context.update_routing("complete cloud directory and device information synchronized");
        context.set_catalog_problem(catalog_problem);
        context.changed.notify(usize::MAX);
        if update.membership_changed {
            super::local::refresh_access(&context);
        }
        let path = context
            .mijia_path()
            .expect("the selected Mijia session is current");
        let token = &path;
        for did in members {
            // A home member missing from the home catalog remains
            // visible to group membership, but cannot be described until its
            // directory record establishes whether it is a split alias.
            let known = context.directory.borrow().devices[&did].work.is_some()
                || context.directory.borrow().devices[&did]
                    .latest_description
                    .is_some();
            if !known
                && catalog.as_ref().is_none_or(|(catalog, _)| {
                    !catalog.devices.iter().any(|record| record.did == did)
                })
            {
                continue;
            }
            // Group-like records are admitted only by a confirmed catalog
            // relation, never through the ordinary home description path.
            let group_like = {
                let live = context.directory.borrow();
                live.group(&did).is_some()
                    || crate::xiaomi::capability::is_light_group(
                        &did,
                        live.devices[&did]
                            .cloud_access
                            .as_ref()
                            .map(|access| access.model.as_str())
                            .unwrap_or_default(),
                    )
            };
            if group_like {
                continue;
            }
            // Capture the target metadata this load is allowed to apply.
            let target = context.directory.borrow().devices[&did]
                .cloud_access
                .as_ref()
                .map(|access| (access.model.clone(), access.instance_type.clone()));
            // A directory target change retires the in-flight load so a new
            // target can start instead of waiting for a result that will be
            // discarded. Online changes keep the same target.
            let retired = context
                .directory
                .borrow_mut()
                .devices
                .get_mut(&did)
                .and_then(|slot| slot.retarget_loading(&target));
            if let Some(life) = retired {
                life.close();
            }
            let prepare = context.directory.borrow().devices[&did].needs_description();
            if !prepare {
                context.resolved_description_target(&did);
                context.reconcile(&did)?;
                continue;
            }
            let life = {
                let mut live = context.directory.borrow_mut();
                live.devices
                    .get_mut(&did)
                    .unwrap()
                    .start_loading(target.clone())
            };
            let current = context.clone();
            let client = cloud.clone();
            let credentials = credentials.clone();
            let captured_token = token.clone();
            let device = context.mijia.clone();
            let home = home.clone();
            let captured_scope = scope.clone();
            let task = async move {
                if life.is_closed()
                    || !current.current_mijia(&captured_token)
                    || current.directory.borrow().scope.as_ref() != Some(&captured_scope)
                {
                    let cleared = current
                        .directory
                        .borrow_mut()
                        .devices
                        .get_mut(&did)
                        .is_some_and(|slot| slot.finish_loading(&life));
                    if cleared {
                        current.request_sync();
                    }
                    return Ok(());
                }
                let Some(result) = future::or(
                    async {
                        current.mijia_retired(&captured_token).await;
                        None
                    },
                    future::or(
                        async {
                            life.ended().await;
                            None
                        },
                        async {
                            Some(
                                catalog::load_device(&client, &device, &credentials, &home, &did)
                                    .await,
                            )
                        },
                    ),
                )
                .await
                else {
                    let cleared = current
                        .directory
                        .borrow_mut()
                        .devices
                        .get_mut(&did)
                        .is_some_and(|slot| slot.finish_loading(&life));
                    if cleared {
                        current.request_sync();
                    }
                    return Ok(());
                };
                // A retired/removed slot, a superseding load or a changed
                // directory target must discard this older result.
                let current_loading = {
                    let live = current.directory.borrow();
                    let Some(slot) = live.devices.get(&did) else {
                        return Ok(());
                    };
                    slot.loading_is(&life)
                        && slot
                            .cloud_access
                            .as_ref()
                            .map(|access| (access.model.clone(), access.instance_type.clone()))
                            == target
                };
                if !current_loading
                    || !current.current_mijia(&captured_token)
                    || current.directory.borrow().scope.as_ref() != Some(&captured_scope)
                {
                    let cleared = current
                        .directory
                        .borrow_mut()
                        .devices
                        .get_mut(&did)
                        .is_some_and(|slot| slot.finish_loading(&life));
                    if cleared {
                        current.request_sync();
                    }
                    return Ok(());
                }
                if let Some(slot) = current.directory.borrow_mut().devices.get_mut(&did) {
                    slot.finish_loading(&life);
                }
                match result {
                    Ok(description) => {
                        let matches_target = description.raw.key
                            == crate::device::DeviceKey::new("xiaomi", &did)
                            && target.as_ref().is_none_or(|(model, urn)| {
                                *model == description.raw.model
                                    && *urn == description.raw.instance_type
                            });
                        if matches_target {
                            current
                                .directory
                                .borrow_mut()
                                .accept_description(&did, description);
                            // The new latest fact must enter the next
                            // directory pass so its access facts are read
                            // without another description load.
                            current.request_sync();
                        } else {
                            current.pending_description(
                                &did,
                                "device details no longer match the requested description".into(),
                            );
                        }
                    }
                    Err(error) => {
                        // A failed new description is diagnostic only; the
                        // committed runtime keeps serving and the latest fact
                        // is retained for the next retry. Temporary fetch
                        // failures must not pause account-wide HTTP control;
                        // real access rejections keep their source rule.
                        current.pending_description(&did, error.to_string());
                        if let CatalogError::Cloud(error) = &error
                            && !error.is_temporary()
                        {
                            current.cloud_error(&captured_token, Some(&did), error);
                        }
                    }
                }
                current.stage();
                Ok(())
            };
            context.tasks.spawn(task);
            context.changed.notify(usize::MAX);
        }
        if let Some(update) = relation_update {
            for (did, reason) in &update.errors {
                log::warn!("Native group {did} relation not confirmed: {reason}");
            }
            for group in &update.active {
                log::debug!(
                    "Native group {} model {} instance {} confirmed with {} members",
                    group.membership.group_did,
                    group.model,
                    group.instance_type.as_deref().unwrap_or("missing"),
                    group.membership.members.len()
                );
            }
            context.sync_groups(cloud, token, &update.active)?;
        }
        context.stage();
        synced_home = Some(home);
        due = if catalog.is_some() {
            context.clock.now() + MEMBER_INTERVAL
        } else {
            context
                .directory
                .borrow_mut()
                .retry_deadline(context.clock.now())
        };
    }
}

impl Context {
    async fn home_device_info(
        &self,
        path: &CloudPath,
        home: &OwnedHome,
        requested: &[String],
    ) -> Option<Result<BTreeMap<String, CloudDeviceInfo>, CloudError>> {
        let fetch = self.mijia.get_home_devices(&path.session, home, requested);
        let result = future::or(
            async {
                self.mijia_retired(path).await;
                None
            },
            async { Some(fetch.await) },
        )
        .await?;
        Some(result.map(|infos| {
            infos
                .into_iter()
                .map(|info| (info.did.clone(), info))
                .collect()
        }))
    }

    /// Query rejected devices between full syncs. Only the full directory
    /// establishes membership, group relations and description targets.
    async fn check_online(&self, home: &OwnedHome) {
        let checks = {
            let live = self.directory.borrow();
            live.devices
                .iter()
                .filter_map(|(did, slot)| {
                    let check = slot.online_check.clone()?;
                    let work = slot.work.clone()?;
                    let record = live.group(did).map_or(did, |group| &group.record_did);
                    Some((record.clone(), (work, check)))
                })
                .collect::<BTreeMap<_, _>>()
        };
        if checks.is_empty()
            || !self.directory.borrow().scope_valid()
            || self.credentials.borrow().http_paused()
        {
            return;
        }
        let Some(path) = self.mijia_path() else {
            return;
        };
        if path.uid != home.uid || path.home_id.as_ref() != Some(&home.home_id) {
            return;
        }
        let requested = checks.keys().cloned().collect::<Vec<_>>();
        let infos = match self.home_device_info(&path, home, &requested).await {
            Some(Ok(infos)) => Some(infos),
            Some(Err(error)) => {
                if error.is_unauthorized() {
                    self.cloud_error(&path, None, &error);
                }
                log::warn!("Cloud online check failed: {error}");
                None
            }
            None => None,
        };
        let current = self.current_mijia(&path) && self.directory.borrow().scope_valid();
        for (record, (work, check)) in checks {
            let did = &work.key.id;
            let pending = self
                .directory
                .borrow_mut()
                .devices
                .get_mut(did)
                .is_some_and(|slot| slot.finish_online_check(&check));
            if pending
                && current
                && !work.life.is_closed()
                && let Some(infos) = &infos
            {
                let online = infos.get(&record).map(|info| info.online);
                self.cloud_online(
                    did,
                    online,
                    &format!("Cloud information refreshed after {check}"),
                );
            }
        }
    }

    fn discard_rematch(&self) {
        if self.configuration.borrow().waiting_for_home {
            self.directory.borrow_mut().discard_rematch();
            self.stage();
        }
    }
}
