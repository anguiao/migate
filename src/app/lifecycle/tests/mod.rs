use crate::storage::tests::database::open_database;
use diesel::connection::SimpleConnection;
mod account;
mod fabric;
mod process;
mod recovery;

fn matter_address(port: u16) -> std::net::SocketAddr {
    let mut address = rs_matter::transport::MATTER_SOCKET_BIND_ADDR;
    address.set_port(port);
    address
}

use super::{Advertisement, BridgeOptions, StartupGate, run_source_bridge};
use crate::app::tests::support::{outlet, status};
use crate::{
    management::bridge::Management, storage::Store, xiaomi::adapter::tests::app_source::AppSource,
};
use futures_lite::future::{self, block_on, poll_once};
use std::{cell::Cell, rc::Rc};

struct Dropped(Rc<Cell<bool>>);
impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.set(true);
    }
}
#[test]
fn preparation_interrupt_drops_source_and_cancels_queued_commands() {
    block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let identity = store.load_identity().unwrap();
        let management = status(&store);
        let AppSource {
            adapter,
            handle,
            physical,
            mut receivers,
        } = AppSource::new(&store, Some(outlet()));
        let device = physical.unwrap();
        let receiver = receivers.remove(0);
        drop(handle);
        device.functions()[0].observe(false);
        device.set_availability(crate::device::Availability::Available);
        let command = device.functions()[0].execute(crate::device::Command::On);
        let mut command = Box::pin(command);
        assert!(poll_once(command.as_mut()).await.is_none());
        let dropped = Rc::new(Cell::new(false));
        let guard = Dropped(dropped.clone());
        let resources = (receiver, adapter);
        let source = async move {
            let _guard = guard;
            let _resources = resources;
            future::pending().await
        };
        run_source_bridge(
            BridgeOptions {
                store: &store,
                identity: &identity,

                port: 0,
            },
            future::pending(),
            source,
            &management,
            &mut Advertisement::new(0),
            async { Ok(()) },
            |_| panic!("must not pair before ready"),
        )
        .await
        .unwrap();
        assert!(dropped.get());
        assert_eq!(command.await, Err(crate::device::CommandError::Cancelled));
    });
}
#[test]
fn source_errors_and_unexpected_completion_stop_preparation() {
    for failure in [true, false] {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let identity = store.load_identity().unwrap();
        let management = status(&store);
        let error = block_on(run_source_bridge(
            BridgeOptions {
                store: &store,
                identity: &identity,

                port: 0,
            },
            future::pending(),
            async {
                if failure {
                    Err("source failed".into())
                } else {
                    Ok(())
                }
            },
            &management,
            &mut Advertisement::new(0),
            future::pending(),
            |_| Ok(()),
        ))
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            if failure {
                "source failed"
            } else {
                "Device source ended unexpectedly"
            }
        );
    }
}

#[test]
fn source_completion_after_matter_startup_stops_serving_and_drops_commands() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            block_on(async {
                for failure in [true, false] {
                    let directory = tempfile::tempdir().unwrap();
                    let store = Store::open(directory.path()).unwrap();
                    let identity = store.load_identity().unwrap();
                    let management = status(&store);
                    let source = AppSource::new(&store, Some(outlet()));
                    source.read_power(false);
                    let AppSource {
                        adapter,
                        handle,
                        physical,
                        mut receivers,
                    } = source;
                    let device = physical.unwrap();
                    let receiver = receivers.remove(0);
                    device.set_availability(crate::device::Availability::Available);
                    let mut command =
                        Box::pin(device.functions()[0].execute(crate::device::Command::On));
                    assert!(poll_once(command.as_mut()).await.is_none());
                    let started = event_listener::Event::new();
                    let listening = started.listen();
                    let paired = Cell::new(false);
                    let dropped = Rc::new(Cell::new(false));
                    let guard = Dropped(dropped.clone());
                    let source = async move {
                        let _guard = guard;
                        let _adapter = adapter;
                        let _receiver = receiver;
                        listening.await;
                        if failure {
                            Err("source failed after startup".into())
                        } else {
                            Ok(())
                        }
                    };
                    let error = run_source_bridge(
                        BridgeOptions {
                            store: &store,
                            identity: &identity,

                            port: 0,
                        },
                        async { Ok(handle) },
                        source,
                        &management,
                        &mut Advertisement::new(0),
                        future::pending(),
                        |_| {
                            paired.set(true);
                            started.notify(usize::MAX);
                            Ok(())
                        },
                    )
                    .await
                    .unwrap_err();
                    assert!(paired.get());
                    assert_eq!(
                        error.to_string(),
                        if failure {
                            "source failed after startup"
                        } else {
                            "Device source ended unexpectedly"
                        }
                    );
                    assert!(dropped.get());
                    assert_eq!(command.await, Err(crate::device::CommandError::Cancelled));
                    assert_eq!(
                        device.functions()[0].snapshot().power(),
                        Some(crate::device::Power::Off)
                    );
                }
            })
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn serving_interrupt_cancels_active_and_queued_commands_without_changing_power() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            block_on(async {
                let directory = tempfile::tempdir().unwrap();
                let store = Store::open(directory.path()).unwrap();
                let identity = store.load_identity().unwrap();
                let management = status(&store);
                let source = AppSource::new(&store, Some(outlet()));
                source.read_power(false);
                let AppSource {
                    adapter,
                    handle,
                    physical,
                    mut receivers,
                } = source;
                let device = physical.unwrap();
                let mut receiver = receivers.remove(0);
                device.set_availability(crate::device::Availability::Available);
                let before = device.functions()[0].snapshot();
                let mut active =
                    Box::pin(device.functions()[0].execute(crate::device::Command::On));
                let mut queued =
                    Box::pin(device.functions()[0].execute(crate::device::Command::Toggle));
                assert!(poll_once(active.as_mut()).await.is_none());
                assert!(poll_once(queued.as_mut()).await.is_none());
                let stop = event_listener::Event::new();
                let listening = stop.listen();
                let serving = event_listener::Event::new();
                let serving_started = serving.listen();
                let stop_ref = &stop;
                let dropped = Rc::new(Cell::new(false));
                let guard = Dropped(dropped.clone());
                let source = async move {
                    let _guard = guard;
                    let _adapter = adapter;
                    serving_started.await;
                    let _active = receiver.next_operation().await.unwrap();
                    stop_ref.notify(usize::MAX);
                    let _receiver = receiver;
                    future::pending().await
                };
                run_source_bridge(
                    BridgeOptions {
                        store: &store,
                        identity: &identity,

                        port: 0,
                    },
                    async { Ok(handle) },
                    source,
                    &management,
                    &mut Advertisement::new(0),
                    async {
                        listening.await;
                        Ok(())
                    },
                    |_| {
                        serving.notify(usize::MAX);
                        Ok(())
                    },
                )
                .await
                .unwrap();
                assert!(dropped.get());
                assert_eq!(active.await, Err(crate::device::CommandError::Cancelled));
                assert_eq!(queued.await, Err(crate::device::CommandError::Cancelled));
                let after = device.functions()[0].snapshot();
                assert_eq!(after.power(), before.power());
                assert_eq!(after.lighting(), before.lighting());
                assert_eq!(
                    after.availability,
                    crate::device::Availability::Unavailable("Xiaomi adapter stopped".into())
                );
            })
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn empty_configuration_starts_and_serves_a_later_update() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            block_on(async {
                let directory = tempfile::tempdir().unwrap();
                let store = Store::open(directory.path()).unwrap();
                let identity = store.load_identity().unwrap();
                let management = status(&store);
                let started = event_listener::Event::new();
                let listener = started.listen();
                let source = AppSource::new(&store, None);
                let handle = source.handle.clone();
                let error = run_source_bridge(
                    BridgeOptions {
                        store: &store,
                        identity: &identity,

                        port: 0,
                    },
                    async { Ok(handle) },
                    async {
                        listener.await;
                        let rebuilt = started.listen();
                        source.describe(outlet());
                        source.stage();
                        rebuilt.await;
                        Err("source update served".into())
                    },
                    &management,
                    &mut Advertisement::new(0),
                    async {
                        async_io::Timer::after(std::time::Duration::from_secs(10)).await;
                        Err("timed out waiting for the bridge to serve the update".into())
                    },
                    |_| {
                        started.notify(usize::MAX);
                        Ok(())
                    },
                )
                .await
                .unwrap_err();
                assert_eq!(error.to_string(), "source update served");
                assert!(
                    store
                        .devices()
                        .load_configuration()
                        .unwrap()
                        .device(outlet().key())
                        .is_some()
                );
            })
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn frequent_configuration_changes_cannot_postpone_the_startup_deadline() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            block_on(async {
                let directory = tempfile::tempdir().unwrap();
                let store = Store::open(directory.path()).unwrap();
                let identity = store.load_identity().unwrap();
                let management = status(&store);
                let source = AppSource::new(&store, Some(outlet()));
                source.confirm_all();
                let app = Rc::new(crate::app::App::open(source.handle.clone(), store.clone()));
                let committed = app.clone();
                let updates = Rc::new(Cell::new(0));
                let source_updates = updates.clone();
                let (expire, deadline) = flume::bounded(0);
                let gate = StartupGate::until(deadline);
                let source = async move {
                    let mut expire = Some(expire);
                    future::yield_now().await;
                    source.describe(
                        crate::device::PhysicalDeviceDescription::new(
                            crate::device::DeviceKey::new("xiaomi", "new-outlet"),
                            "New outlet",
                            outlet().functions().to_vec(),
                        )
                        .unwrap(),
                    );
                    source.read_power(false);
                    loop {
                        source.stage();
                        source_updates.set(source_updates.get() + 1);
                        if source_updates.get() == 4 {
                            drop(expire.take());
                        }
                        future::yield_now().await;
                    }
                };
                let started = event_listener::Event::new();
                let listening = started.listen();
                let published_at_start = Cell::new(0);

                let mut advertisement = Advertisement::new(0);
                let bridge = super::run_lifecycle(
                    BridgeOptions {
                        store: &store,
                        identity: &identity,

                        port: 0,
                    },
                    async { Ok((app, gate)) },
                    source,
                    &management,
                    &mut advertisement,
                    async {
                        listening.await;
                        Ok(())
                    },
                    |_| {
                        assert!(updates.get() >= 4);
                        assert!(
                            !committed
                                .source
                                .initial_reads_ready(&committed.current().configuration)
                        );
                        published_at_start.set(committed.matter_configuration().entries.len());
                        started.notify(usize::MAX);
                        Ok(())
                    },
                );
                future::or(bridge, async {
                    async_io::Timer::after(std::time::Duration::from_secs(5)).await;
                    panic!("configuration changes postponed Matter startup")
                })
                .await
                .unwrap();
                assert_eq!(published_at_start.get(), 2);
            })
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn relay_mapping_restarts_the_running_matter_instance_once() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| block_on(relay_mapping()))
        .unwrap()
        .join()
        .unwrap();
}

async fn relay_mapping() {
    use crate::management::{
        RelayType, Request, Target,
        device::{Change, DeviceError, DeviceResult, execute},
    };
    use crate::{
        device::RelayMode, matter::tests::support::PublishedRelayModel, storage::tests::fixtures,
        xiaomi::capability::tests::source::SourceFixture,
    };
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let fixture = SourceFixture::new(
        "panel",
        "zimi.switch.dhkg01",
        serde_json::from_str(include_str!(
            "../../../../tests/fixtures/miot/zimi-dhkg01-v2.json"
        ))
        .unwrap(),
    );
    let mut configuration = fixtures::planned(&store, vec![fixture]);
    configuration.relay_channels[0].mode = Some(RelayMode::Wired);
    fixtures::save(&store, &configuration);
    let identity = store.load_identity().unwrap();
    let management = status(&store);
    let source = AppSource::new(&store, None);
    source.confirm_all();
    source.read_power(false);
    let app = Rc::new(crate::app::App::open(source.handle.clone(), store.clone()));
    let endpoint = configuration.relay_channels[0].endpoint;
    let request = Request::MapRelay {
        target: Target {
            device: "panel".into(),
            function: Some("relay:2".into()),
        },
        kind: RelayType::Light,
    };
    let starts = Cell::new(0);
    let started = event_listener::Event::new();
    let done = event_listener::Event::new();
    let stopping = done.listen();

    let mut advertisement = Advertisement::new(0);
    let bridge = super::run_lifecycle(
        BridgeOptions {
            store: &store,
            identity: &identity,
            port: 0,
        },
        async { Ok((app.clone(), StartupGate::new(std::time::Duration::ZERO))) },
        async move {
            let _source = source;
            future::pending().await
        },
        &management,
        &mut advertisement,
        async {
            stopping.await;
            Ok(())
        },
        |_| {
            starts.set(starts.get() + 1);
            started.notify(usize::MAX);
            Ok(())
        },
    );
    let controller = async {
        loop {
            let listener = started.listen();
            if starts.get() >= 1 {
                break;
            }
            listener.await;
        }
        let before = PublishedRelayModel::new(&app, &store);
        before.check_relay_type(endpoint, false);
        let original_id = before.unique_id(endpoint).await;
        let mut database = open_database(store.path());
        database.batch_execute("CREATE TRIGGER fail_mapping BEFORE UPDATE OF root_version ON home_configuration BEGIN SELECT RAISE(ABORT, 'injected'); END;").unwrap();
        assert!(matches!(
            execute(&app, &request).await,
            Err(DeviceError::Configuration { .. })
        ));
        database.batch_execute("DROP TRIGGER fail_mapping").unwrap();
        assert!(!app.pending());
        assert!(app.plan().unwrap().is_none());
        assert_eq!(starts.get(), 1);
        PublishedRelayModel::new(&app, &store).check_relay_type(endpoint, false);
        assert!(matches!(
            execute(&app, &request).await,
            Ok(DeviceResult::Configured {
                change: Change::Pending,
                ..
            })
        ));
        loop {
            let listener = started.listen();
            if starts.get() >= 2 {
                break;
            }
            listener.await;
        }
        let after = PublishedRelayModel::new(&app, &store);
        after.check_relay_type(endpoint, true);
        assert_eq!(after.unique_id(endpoint).await, original_id);
        assert_eq!(
            crate::matter::tests::support::persisted_root_version(&store),
            configuration.root_version + 1
        );
        assert!(!app.pending());
        assert!(matches!(
            execute(&app, &request).await,
            Ok(DeviceResult::Configured {
                change: Change::Unchanged,
                ..
            })
        ));
        assert!(!app.pending());
        assert!(app.plan().unwrap().is_none());
        assert_eq!(starts.get(), 2);
        done.notify(usize::MAX);
    };
    future::or(
        async {
            future::zip(bridge, controller).await.0.unwrap();
        },
        async {
            async_io::Timer::after(std::time::Duration::from_secs(20)).await;
            panic!("timed out waiting for the relay mapping or Matter restart");
        },
    )
    .await;
}

struct WaitingDeadline(event_listener::Event);
impl super::StartupDeadline for WaitingDeadline {
    fn expired(&self) -> bool {
        false
    }
    async fn wait(&self) {
        self.0.notify(usize::MAX);
        future::pending::<()>().await;
    }
}

#[test]
fn failed_withdrawal_during_startup_stops_before_serving_and_retains_the_commit() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            block_on(async {
                let directory = tempfile::tempdir().unwrap();
                let store = Store::open(directory.path()).unwrap();
                let identity = store.load_identity().unwrap();
                let management = status(&store);
                let source = AppSource::new(&store, Some(outlet()));
                source.confirm_all();
                let app = Rc::new(crate::app::App::open(source.handle.clone(), store.clone()));
                let saved = store.devices().load_configuration().unwrap();
                open_database(store.path())
                    .batch_execute(
                        "CREATE TRIGGER fail_withdrawal AFTER DELETE ON device_admission
                 BEGIN SELECT RAISE(ABORT, 'injected'); END;",
                    )
                    .unwrap();
                let waiting = event_listener::Event::new();
                let waiting_seen = waiting.listen();
                let gate = StartupGate::until(WaitingDeadline(waiting));
                let started = Cell::new(false);

                let mut advertisement = Advertisement::new(0);
                let bridge = super::run_lifecycle(
                    BridgeOptions {
                        store: &store,
                        identity: &identity,

                        port: 0,
                    },
                    async { Ok((app.clone(), gate)) },
                    async {
                        waiting_seen.await;
                        source.remove("test-outlet")?;
                        future::pending().await
                    },
                    &management,
                    &mut advertisement,
                    future::pending(),
                    |_| {
                        started.set(true);
                        Ok(())
                    },
                );
                let result = future::or(bridge, async {
                    async_io::Timer::after(std::time::Duration::from_secs(5)).await;
                    panic!("withdrawal did not stop startup");
                })
                .await;
                let error = result.unwrap_err();
                assert!(error.to_string().contains("withdraw device sources"));
                assert!(
                    !started.get(),
                    "a failed removal must stop the bridge before it serves"
                );
                assert!(app.is_stopped());
                assert!(app.matter_configuration().entries.is_empty());
                assert_eq!(store.devices().load_configuration().unwrap(), saved);
            });
        })
        .unwrap()
        .join()
        .unwrap();
}

// Adapter scenarios use the same lifecycle as the production account.
impl Management {
    pub(crate) async fn run_test_source(
        &self,
        store: &Store,
        port: u16,
        handle: crate::xiaomi::adapter::SourceHandle,
        source: impl Future<Output = Result<(), crate::RuntimeError>>,
        pairing: impl Fn(crate::matter::PairingEvent) -> std::io::Result<()>,
    ) -> Result<(), crate::RuntimeError> {
        let identity = store.load_identity()?;
        run_source_bridge(
            BridgeOptions {
                store,
                identity: &identity,
                port,
            },
            async { Ok(handle) },
            source,
            self,
            &mut Advertisement::new(port),
            future::pending(),
            pairing,
        )
        .await
    }
}
