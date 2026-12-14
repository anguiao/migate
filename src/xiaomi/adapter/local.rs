use super::{
    hub::{AccessRefresh, AccessRequest, Session},
    model::{AdapterError, GatewayStatus},
    state::{Backoff, Context},
};
use crate::xiaomi::{
    central::{CentralError, CentralEvent, SessionHandle},
    discovery::{Discovery, DiscoveryChanges, GatewayRoute},
};
use futures_lite::future;
use std::{rc::Rc, time::Duration};
pub(super) async fn run(context: Rc<Context>, discovery: Discovery) -> Result<(), AdapterError> {
    let mut changes = discovery.subscribe();
    let mut route = None;
    let mut backoff = Backoff::new(1, 30);
    let mut reconnect = Backoff::new(6, 60);
    let mut first_deadline = Some(context.clock.now() + Duration::from_secs(30));
    let mut rediscover_at = None;
    loop {
        let scope = if context.configuration.borrow().waiting_for_home {
            None
        } else {
            context.directory.borrow().scope.clone()
        };
        let mut routes = scope
            .as_ref()
            .map(|scope| discovery.snapshot().routes(&scope.group_id(), None))
            .unwrap_or_default();
        if routes.is_empty() {
            let deadline = if let Some(deadline) = first_deadline {
                context.set_gateway(GatewayStatus::Discovering);
                deadline
            } else {
                // Unrelated adapter and discovery events must not advance the backoff.
                *rediscover_at.get_or_insert_with(|| context.clock.now() + backoff.failed())
            };
            let listener = context.changed.listen();
            future::or(
                async {
                    changes.changed().await?;
                    if scope.is_none() {
                        context.request_sync();
                        context.stage();
                    }
                    Ok::<(), AdapterError>(())
                },
                future::or(
                    async {
                        listener.await;
                        Ok(())
                    },
                    async {
                        context.clock.wait_until(deadline).await;
                        if let Some(scope) = &scope {
                            discovery.rediscover(&scope.group_id());
                        }
                        context.set_gateway(GatewayStatus::Unavailable(
                            AdapterError::NoLocalGateway.to_string(),
                        ));
                        first_deadline = None;
                        rediscover_at = None;
                        Ok(())
                    },
                ),
            )
            .await?;
            continue;
        }
        rediscover_at = None;
        // Continue after the failed session in stable candidate order.
        if let Some(previous) = route.as_ref()
            && let Some(index) = routes.iter().position(|candidate| candidate == previous)
        {
            routes.rotate_left(index + 1);
        }
        let credentials = context.credentials.borrow().record().cloned();
        let Some(credentials) = credentials else {
            let listener = context.changed.listen();
            listener.await;
            continue;
        };
        let mut connected = None;
        let mut failure = AdapterError::NoLocalGateway;
        for selected in routes {
            context.set_gateway(GatewayStatus::Connecting(selected.did.clone()));
            let address = selected.address;
            let result = context.network.gateway(address, &credentials).await;
            match result {
                Ok(session) => {
                    if discovery.snapshot().gateways.iter().any(|gateway| {
                        gateway.did == selected.did
                            && gateway.group_id == selected.group_id
                            && gateway.addresses.contains(&address)
                    }) && context.directory.borrow().scope == scope
                    {
                        connected = Some((selected, session));
                        break;
                    }
                    session.0.close();
                }
                Err(error) => failure = error.into(),
            }
        }
        let result = if let Some((selected, (handle, driver))) = connected {
            reconnect = Backoff::new(6, 60);
            let reconnecting = route.is_some();
            route = Some(selected.clone());
            first_deadline = None;
            let session = Session::new(handle.clone());
            let access = session.access.clone();
            let tasks = session.tasks.clone();
            context.hub.borrow_mut().install(session);
            tasks.spawn(super::refresh::local(context.clone(), handle.clone()));

            context.set_gateway(GatewayStatus::Connected(selected.did.clone()));
            access.request_initial(context.clock.now());
            if reconnecting {
                context.request_sync();
            }
            context.changed.notify(usize::MAX);
            let events = context.clone();
            let event_handle = handle.clone();
            let driving = async {
                driver
                    .run(move |event| match event {
                        CentralEvent::EventOccurred {
                            did,
                            binding,
                            arguments: _arguments,
                            source_time,
                        } => events.native_event(
                            &super::notifications::NotificationSource::Local(event_handle.clone()),
                            &did,
                            binding,
                            source_time,
                        ),
                        CentralEvent::DeviceListChanged { dids } => {
                            events
                                .hub
                                .borrow()
                                .session()
                                .unwrap()
                                .access
                                .request_filtered(dids);
                            events.request_sync();
                        }
                        CentralEvent::PropertyValue {
                            did,
                            binding,
                            value,
                            update_time,
                        } => events.property_value_event(
                            &super::notifications::NotificationSource::Local(event_handle.clone()),
                            &did,
                            binding,
                            &value,
                            update_time,
                            false,
                        ),
                        CentralEvent::PropertySnapshot {
                            did,
                            binding,
                            value,
                            update_time,
                        } => events.property_value_event(
                            &super::notifications::NotificationSource::Local(event_handle.clone()),
                            &did,
                            binding,
                            &value,
                            update_time,
                            true,
                        ),
                    })
                    .await
                    .map_err(AdapterError::Central)
            };
            future::or(
                route_watch(&discovery, &mut changes, &context, &selected),
                future::or(
                    driving,
                    future::or(
                        access_refreshes(context.clone(), handle, access),
                        tasks.run(),
                    ),
                ),
            )
            .await
        } else {
            Err(failure)
        };
        let error = result.err().unwrap_or(AdapterError::Cancelled);
        context.disconnect(error.to_string());
        context.set_gateway(GatewayStatus::Unavailable(error.to_string()));
        if matches!(error, AdapterError::Storage(_) | AdapterError::Discovery(_)) {
            return Err(error);
        }
        let delay = reconnect.failed();
        wait_retry(&context, &discovery, &mut changes, route.as_ref(), delay).await?;
    }
}
pub(super) fn refresh_access(context: &Rc<Context>) {
    if let Some(session) = context.hub.borrow().session() {
        session.access.request(context.clock.now());
    }
}
async fn access_refreshes(
    context: Rc<Context>,
    handle: SessionHandle,
    access: Rc<AccessRefresh>,
) -> Result<(), AdapterError> {
    loop {
        let request = access.next(context.clock.as_ref()).await;
        let current = context.clone();
        let connection = handle.clone();
        let mut affected = None;
        let result = match request {
            AccessRequest::Full => {
                let outcome = handle
                    .get_devices(move |outcome| {
                        if !current.current_local(&connection) {
                            return;
                        }
                        match outcome.result {
                            Ok(entries) => {
                                current.local_list_success(&connection);
                                current.set_access_problem(None);
                                current.observe_access(entries);
                            }
                            Err(CentralError::Cancelled) => {}
                            Err(error) => current.set_access_problem(Some(error.to_string())),
                        }
                    })
                    .await;
                if outcome.result.is_err() {
                    access.retry_full(context.clock.now(), outcome.timeout);
                }
                outcome.result
            }
            AccessRequest::Filtered(dids) => {
                let requested = dids.clone();
                let result = handle
                    .get_devices_filtered(&dids, move |outcome| {
                        if !current.current_local(&connection) {
                            return;
                        }
                        match outcome.result {
                            Ok(entries) => {
                                current.local_list_success(&connection);
                                current.set_access_problem(None);
                                current.observe_access_filtered(&requested, entries);
                            }
                            Err(CentralError::Cancelled) => {}
                            Err(error) => current.set_access_problem(Some(error.to_string())),
                        }
                    })
                    .await
                    .result;
                affected = Some(dids);
                result
            }
        };
        match result {
            Ok(_) => {
                if let Some(dids) = affected {
                    for did in dids {
                        if context.directory.borrow().devices.contains_key(&did) {
                            context.reconcile(&did)?;
                        }
                    }
                    context.changed.notify(usize::MAX);
                } else {
                    context.reconcile_all()?;
                }
            }
            Err(CentralError::Cancelled) => {}
            Err(_) => {}
        }
    }
}
async fn route_watch(
    discovery: &Discovery,
    changes: &mut DiscoveryChanges,
    context: &Context,
    route: &GatewayRoute,
) -> Result<(), AdapterError> {
    loop {
        let listener = context.changed.listen();
        if discovery
            .snapshot()
            .route(&route.group_id, Some(route))
            .as_ref()
            != Some(route)
        {
            return Err(AdapterError::NoLocalGateway);
        }
        future::or(
            async {
                changes
                    .changed()
                    .await
                    .map(|_| ())
                    .map_err(AdapterError::Discovery)
            },
            async {
                listener.await;
                Ok(())
            },
        )
        .await?;
    }
}
pub(super) async fn wait_retry(
    context: &Context,
    discovery: &Discovery,
    changes: &mut DiscoveryChanges,
    previous: Option<&GatewayRoute>,
    delay: Duration,
) -> Result<(), AdapterError> {
    let group = context
        .directory
        .borrow()
        .scope
        .as_ref()
        .map(|scope| scope.group_id());
    let routes = group
        .as_ref()
        .map(|group| discovery.snapshot().routes(group, previous))
        .unwrap_or_default();
    let credentials = context
        .credentials
        .borrow()
        .record()
        .map(|record| (record.uid.clone(), record.hub.clone()));
    let deadline = context.clock.now() + delay;
    future::or(
        async {
            context.clock.wait_until(deadline).await;
            Ok(())
        },
        future::or(
            async {
                loop {
                    changes.changed().await?;
                    if group
                        .as_ref()
                        .map(|group| discovery.snapshot().routes(group, previous))
                        .unwrap_or_default()
                        != routes
                    {
                        return Ok(());
                    }
                }
            },
            async {
                loop {
                    let listener = context.changed.listen();
                    let current = context
                        .credentials
                        .borrow()
                        .record()
                        .map(|record| (record.uid.clone(), record.hub.clone()));
                    if current != credentials {
                        return Ok(());
                    }
                    listener.await;
                }
            },
        ),
    )
    .await
}
