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
        loop {
            let changed = handle.listen();
            if handle.has_scope() {
                break;
            }
            changed.await;
        }
        let app = Rc::new(App::open(handle, store));
        // Cached recognition failures retain their source's committed facts.
        // Apply other valid changes before serving, including real revocations.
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
    serve_instances(
        &app,
        &startup,
        management,
        advertisement,
        (source, stop),
        pairing,
        || Bridge::new(options.store, options.identity, app.clone()),
    )
    .await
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

    fn failed(&mut self, now: Instant) {
        self.at = Some(now + self.delay);
        self.delay = (self.delay * 2).min(Duration::from_secs(60));
    }

    fn restart_delay(&mut self) {
        self.delay = Duration::from_secs(1);
    }
}

async fn serve_instances<'a, D: StartupDeadline>(
    app: &Rc<App>,
    startup: &StartupGate<D>,
    management: &Management<'_>,
    advertisement: &mut Advertisement,
    signals: (
        impl Future<Output = Result<(), RuntimeError>> + Unpin,
        impl Future<Output = Result<(), RuntimeError>> + Unpin,
    ),
    pairing: impl Fn(PairingEvent) -> std::io::Result<()>,
    new_bridge: impl Fn() -> Bridge<'a>,
) -> Result<(), RuntimeError> {
    let (mut source, mut stop) = signals;
    let mut retry = ConfigurationRetry::new(app.pending(), Instant::now());
    loop {
        let bridge = new_bridge();
        let mut runner = Box::pin(async {
            startup.wait(app).await;
            management.set_pairing(bridge.pairing_control());
            bridge
                .run_with_advertisement(app.matter_configuration(), advertisement, &pairing)
                .await
        });
        let mut finishing_advertisement = false;
        loop {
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
                            runner.as_mut().await?;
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
            let wake = match wake {
                Ok(wake) => wake,
                Err(error) => {
                    app.stop_actions();
                    drop(runner);
                    drop(source);
                    bridge.check_failure()?;
                    return Err(error);
                }
            };
            if matches!(wake, Wake::Stop) {
                app.stop_actions();
                drop(runner);
                drop(source);
                bridge.check_failure()?;
                return Ok(());
            }
            if matches!(wake, Wake::Rebuild) {
                break;
            }
            if matches!(wake, Wake::Configuration) {
                retry.restart_delay();
            }
            let candidate = match app.plan() {
                Ok(candidate) => candidate,
                Err(error) => {
                    log::warn!(
                        "Configuration prepare failed; keeping committed configuration: {error}"
                    );
                    app.fail(error.to_string());
                    retry.failed(Instant::now());
                    continue;
                }
            };
            let Some(candidate) = candidate else {
                retry.at = None;
                continue;
            };
            if candidate.rebuild {
                finishing_advertisement = bridge.request_rebuild().is_pending();
                if finishing_advertisement {
                    continue;
                }
                break;
            }
            let prepared = app.prepare(candidate);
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
        }
        app.stop_actions();
        drop(runner);
        bridge.check_failure()?;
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

#[cfg(test)]
mod tests;
