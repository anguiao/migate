mod account;

use self::account::BridgeAccount;
use super::{
    App, BridgeOptions,
    startup::{INITIAL_READ_LIMIT, StartupDeadline, StartupGate},
};
use crate::{
    RuntimeError,
    matter::{Advertisement, Bridge, PairingEvent},
    terminal::{auth::OnlineAuth, bridge::Management, management::Listener},
    xiaomi::{
        adapter::{SourceHandle, XiaomiAdapter},
        auth::AuthService,
        cloud::CloudClient,
        discovery::Discovery,
    },
};
use futures_lite::{
    future,
    io::{AsyncBufRead, AsyncWrite},
};
use std::{
    future::Future,
    rc::Rc,
    time::{Duration, Instant},
};

/// Wait for the source topology and open the one committed configuration,
/// then drive it with the shared lifecycle.
pub async fn run_xiaomi_bridge(
    options: BridgeOptions<'_>,
    ready: impl Future<Output = Result<SourceHandle, RuntimeError>>,
    source: impl Future<Output = Result<(), RuntimeError>>,
    input: impl AsyncBufRead + Unpin,
    output: impl AsyncWrite + Unpin,
    interrupt: impl Future<Output = Result<(), RuntimeError>>,
    pairing: impl Fn(PairingEvent) -> std::io::Result<()>,
) -> Result<(), RuntimeError> {
    run_xiaomi_bridge_with_terminal(
        options,
        ready,
        source,
        BridgeTerminal {
            input,
            output,
            listener: None,
        },
        interrupt,
        pairing,
    )
    .await
}

pub struct BridgeTerminal<'a, I, O> {
    pub input: I,
    pub output: O,
    pub listener: Option<&'a Listener<'a>>,
}

/// Run the foreground session and management clients throughout bridge startup and serving.
pub async fn run_xiaomi_bridge_with_terminal(
    options: BridgeOptions<'_>,
    ready: impl Future<Output = Result<SourceHandle, RuntimeError>>,
    source: impl Future<Output = Result<(), RuntimeError>>,
    terminal: BridgeTerminal<'_, impl AsyncBufRead + Unpin, impl AsyncWrite + Unpin>,
    interrupt: impl Future<Output = Result<(), RuntimeError>>,
    pairing: impl Fn(PairingEvent) -> std::io::Result<()>,
) -> Result<(), RuntimeError> {
    let management = Management::new(options.status);
    let sessions = management.serve(terminal.input, terminal.output, terminal.listener);
    let mut advertisement = Advertisement::new(options.port);
    run_source_bridge(
        options,
        ready,
        source,
        &management,
        &mut advertisement,
        future::or(interrupt, sessions),
        pairing,
    )
    .await
}

/// Keep management open while the saved Xiaomi account starts, serves and stops.
pub async fn run_managed_xiaomi_bridge(
    options: BridgeOptions<'_>,
    cloud: CloudClient,
    auth: &AuthService,
    terminal: BridgeTerminal<'_, impl AsyncBufRead + Unpin, impl AsyncWrite + Unpin>,
    interrupt: impl Future<Output = Result<(), RuntimeError>>,
    pairing: impl Fn(PairingEvent) -> std::io::Result<()>,
) -> Result<(), RuntimeError> {
    let management = Management::new(options.status);
    let account = BridgeAccount::new(options.store.xiaomi(), &management)?;
    let (executable, data_dir) = options.status.invocation_paths();
    let sessions = account.serve(OnlineAuth::new(auth, executable, data_dir), terminal);
    account
        .run(
            options,
            || {
                let (discovery, driver) = Discovery::start()?;
                let (adapter, ready) =
                    XiaomiAdapter::new(options.store.clone(), cloud.clone(), discovery)?;
                let handle = adapter.source_handle();
                let networking = future::or(
                    async {
                        adapter
                            .run(|report| options.status.update_adapter(report))
                            .await?;
                        Err::<(), RuntimeError>("Xiaomi adapter ended unexpectedly".into())
                    },
                    async {
                        driver.run().await?;
                        Err::<(), RuntimeError>("Gateway discovery ended unexpectedly".into())
                    },
                );
                Ok((
                    handle,
                    async {
                        ready.wait().await?;
                        Ok(())
                    },
                    networking,
                ))
            },
            future::or(interrupt, sessions),
            pairing,
        )
        .await
}

async fn run_source_bridge(
    options: BridgeOptions<'_>,
    ready: impl Future<Output = Result<SourceHandle, RuntimeError>>,
    source: impl Future<Output = Result<(), RuntimeError>>,
    management: &Management<'_>,
    advertisement: &mut Advertisement,
    stop: impl Future<Output = Result<(), RuntimeError>>,
    pairing: impl Fn(PairingEvent) -> std::io::Result<()>,
) -> Result<(), RuntimeError> {
    let store = options.store.clone();
    let prepare = async {
        let handle = ready.await?;
        management.wait_for_home();
        let app = Rc::new(App::open(handle, store));
        let mut retry = ConfigurationRetry::new(false, Instant::now());
        loop {
            let changed = app.listen();
            if !app.source.has_scope() {
                changed.await;
                continue;
            }
            // Apply valid changes before opening the Matter store. During a
            // rebind the previous home's subscriptions remain on disk until
            // the new configuration commits.
            match app.plan() {
                Ok(Some(plan)) => {
                    let prepared = app.prepare(plan);
                    if let Err(error) = app.apply(prepared) {
                        log::warn!(
                            "Startup configuration apply failed; keeping committed configuration: {error}"
                        );
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    log::warn!(
                        "Startup configuration prepare failed; keeping committed configuration: {error}"
                    );
                    app.fail(error.to_string());
                }
            }
            if !app.current().configuration.waiting_for_home {
                break;
            }
            async_io::Timer::at(retry.failed(Instant::now())).await;
        }
        Ok::<_, RuntimeError>((app, StartupGate::new(INITIAL_READ_LIMIT)))
    };
    run_lifecycle(
        options,
        prepare,
        source,
        management,
        advertisement,
        stop,
        pairing,
    )
    .await
}

/// The one bridge lifecycle: one application configuration owner races the
/// source, the process or account stop signal, and the real Matter runner.
async fn run_lifecycle<D: StartupDeadline>(
    options: BridgeOptions<'_>,
    prepare: impl Future<Output = Result<(Rc<App>, StartupGate<D>), RuntimeError>>,
    source: impl Future<Output = Result<(), RuntimeError>>,
    management: &Management<'_>,
    advertisement: &mut Advertisement,
    stop: impl Future<Output = Result<(), RuntimeError>>,
    pairing: impl Fn(PairingEvent) -> std::io::Result<()>,
) -> Result<(), RuntimeError> {
    let mut source = Box::pin(async {
        source.await?;
        Err::<(), RuntimeError>("Device source ended unexpectedly".into())
    });
    let mut stop = Box::pin(stop);
    let app = future::or(
        async {
            stop.as_mut().await?;
            Ok(None)
        },
        future::or(
            async {
                source.as_mut().await?;
                Ok(None)
            },
            async { prepare.await.map(Some) },
        ),
    )
    .await?;
    let Some((app, startup)) = app else {
        return Ok(());
    };
    management.publish(app.clone());
    log::info!("MiGate bridge_id={}", options.identity.bridge_id);
    let mut retry = ConfigurationRetry::new(app.pending(), Instant::now());
    loop {
        let bridge = Bridge::new(options.store, options.identity, app.clone());
        let runner = Box::pin(async {
            startup.wait(&app).await;
            management.set_pairing(bridge.pairing_control());
            bridge
                .run_with_advertisement(app.matter_configuration(), advertisement, &pairing)
                .await
        });
        let Some(active_source) = serve_instance(
            &app,
            &startup,
            &bridge,
            &mut retry,
            source,
            stop.as_mut(),
            runner,
        )
        .await?
        else {
            return Ok(());
        };
        source = active_source;
        app.current();
        app.rebuild_pending.set(false);
        // Reacquire the latest inputs after releasing the old protocol and socket.
        let latest = match app.plan() {
            Ok(latest) => latest,
            Err(error) => {
                log::warn!(
                    "Late configuration prepare failed; restarting the committed configuration: {error}"
                );
                app.fail(error.to_string());
                retry.failed(Instant::now());
                continue;
            }
        };
        if let Some(latest) = latest {
            let prepared = app.prepare(latest);
            match app.apply(prepared) {
                Ok(()) => {
                    retry.at = None;
                    retry.restart_delay();
                }
                Err(error) => {
                    log::warn!(
                        "Configuration apply failed; keeping committed configuration: {error}"
                    );
                    retry.failed(Instant::now());
                }
            }
        } else {
            retry.at = None;
        }
    }
}

struct ConfigurationRetry {
    at: Option<Instant>,
    delay: Duration,
}

impl ConfigurationRetry {
    fn new(pending: bool, now: Instant) -> Self {
        let delay = Duration::from_secs(1);
        Self {
            at: pending.then_some(now + delay),
            delay,
        }
    }

    fn failed(&mut self, now: Instant) -> Instant {
        let at = now + self.delay;
        self.at = Some(at);
        self.delay = (self.delay * 2).min(Duration::from_secs(60));
        at
    }

    fn restart_delay(&mut self) {
        self.delay = Duration::from_secs(1);
    }
}

/// Only a rebuild returns the live device source for the next Matter instance.
async fn serve_instance<S: Future<Output = Result<(), RuntimeError>> + Unpin>(
    app: &App,
    startup: &StartupGate<impl StartupDeadline>,
    bridge: &Bridge<'_>,
    retry: &mut ConfigurationRetry,
    mut source: S,
    mut stop: impl Future<Output = Result<(), RuntimeError>> + Unpin,
    mut runner: impl Future<Output = Result<(), RuntimeError>> + Unpin,
) -> Result<Option<S>, RuntimeError> {
    let mut finishing_advertisement = false;
    let exit = loop {
        let changed = app.listen();
        let scheduled_retry = async {
            if let Some(at) = retry.at {
                async_io::Timer::at(at).await;
            } else {
                future::pending::<()>().await;
            }
        };
        enum Wake {
            Stop,
            Configuration,
            Retry,
            Rebuild,
        }
        let prefer_runner = startup.prefer_runner();
        let wake = future::or(
            async {
                (&mut stop).await?;
                Ok::<_, RuntimeError>(Wake::Stop)
            },
            future::or(
                async {
                    (&mut source).await?;
                    Ok(Wake::Stop)
                },
                async {
                    let protocol = async {
                        (&mut runner).await?;
                        Ok(Wake::Rebuild)
                    };
                    if finishing_advertisement {
                        return protocol.await;
                    }
                    let configuration = async {
                        changed.await;
                        Ok(Wake::Configuration)
                    };
                    let retry = async {
                        scheduled_retry.await;
                        Ok(Wake::Retry)
                    };
                    if prefer_runner {
                        future::or(protocol, future::or(configuration, retry)).await
                    } else {
                        future::or(configuration, future::or(protocol, retry)).await
                    }
                },
            ),
        )
        .await;
        match wake {
            Err(error) => break Err(error),
            Ok(Wake::Stop) => break Ok(false),
            Ok(Wake::Rebuild) => break Ok(true),
            Ok(Wake::Configuration) => retry.restart_delay(),
            Ok(Wake::Retry) => {}
        }
        let candidate = match app.plan() {
            Ok(candidate) => candidate,
            Err(error) => {
                log::warn!(
                    "Configuration prepare failed; keeping committed configuration: {error}"
                );
                app.fail(error.to_string());
                retry.failed(Instant::now());
                if !app.rebuild_pending.get() {
                    continue;
                }
                None
            }
        };
        if app.rebuild_pending.get() || candidate.as_ref().is_some_and(|plan| plan.rebuild) {
            finishing_advertisement = bridge.request_rebuild().is_pending();
            if finishing_advertisement {
                continue;
            }
            break Ok(true);
        }
        let Some(candidate) = candidate else {
            retry.at = None;
            continue;
        };
        let prepared = app.prepare(candidate);
        match app.apply(prepared) {
            Ok(()) => {
                retry.at = None;
                retry.restart_delay();
            }
            Err(error) => {
                log::warn!("Configuration apply failed; keeping committed configuration: {error}");
                retry.failed(Instant::now());
            }
        }
    };
    app.stop_actions();
    drop(runner);
    // Release the source on shutdown before checking for the last callback failure.
    let next_source = exit.map(|rebuild| rebuild.then_some(source));
    bridge.check_failure()?;
    next_source
}

#[cfg(test)]
mod tests;
