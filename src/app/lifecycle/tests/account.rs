use super::{fabric::store_test_fabric, matter_address};
use crate::{
    app::{App, BridgeOptions, lifecycle::account::BridgeAccount, tests::support::outlet},
    configuration::Scope,
    device::{
        Availability, Command, CommandError, DeviceKey, DeviceRequest, PhysicalDeviceDescription,
        Power,
    },
    management::{
        Failure, Request, Response, Target,
        bridge::{
            AuthFailure, AuthOperation, AuthOutcome, Management, PairingFailure, Phase, Window,
        },
        device::DeviceResult,
        local::{Client, ClientError, Listener},
    },
    matter::{PairingEvent, tests::support::running_parts},
    storage::{InstanceLock, SOCKET_FILE_NAME, Store, XiaomiStore, tests::xiaomi_credentials},
    xiaomi::{
        adapter::tests::app_source::AppSource,
        auth::tests::{controlled_login, wait_for_test_signal},
        discovery::Discovery,
    },
};
use async_io::{Async, Timer};
use event_listener::Event;
use futures_lite::{
    future::{self, block_on, poll_once},
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
};
use std::{
    cell::{Cell, RefCell},
    net::{Ipv6Addr, TcpListener, UdpSocket},
    os::unix::net::UnixStream,
    path::Path,
    pin::pin,
    rc::Rc,
    time::Duration,
};

const FIRST_UID: &str = "account";
const SECOND_UID: &str = "next-account";
const OLD_OUTLET: &str = "test-outlet";
const NEXT_OUTLET: &str = "next-outlet";
const FABRIC_KEY: u16 = rs_matter::persist::FABRIC_KEYS_START + 1;
#[test]
fn account_recovery_keeps_the_management_connection_and_uses_the_new_matter_window() {
    exercise_account_changes(false);
}

#[test]
fn logout_and_account_switch_release_matter_and_restore_the_same_home_pairing() {
    exercise_account_changes(true);
}

fn exercise_account_changes(paired: bool) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || block_on(account_changes(paired)))
        .unwrap()
        .join()
        .unwrap();
}

fn reserve_matter_port() -> TcpListener {
    // Keep concurrent account tests off this port across logout. Using the
    // registered range also keeps unrelated ephemeral UDP binds off it.
    for port in 20_000..21_000 {
        let address = matter_address(port);
        match TcpListener::bind((Ipv6Addr::LOCALHOST, port))
            .and_then(|lease| UdpSocket::bind(address).map(|_| lease))
        {
            Ok(lease) => return lease,
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(error) => panic!("cannot reserve {address} for the Matter test: {error}"),
        }
    }
    panic!("no available Matter test port in 20000..21000");
}

async fn account_changes(paired: bool) {
    let directory = tempfile::tempdir_in("/tmp").unwrap();
    let instance = InstanceLock::acquire(directory.path()).unwrap();
    let listener = Listener::bind(&instance).unwrap();
    let store = Store::open(directory.path()).unwrap();
    let identity = store.load_identity().unwrap();
    let xiaomi = store.xiaomi();
    if paired {
        store_test_fabric(&store);
    }
    let fabric = store.matter().get(FABRIC_KEY).unwrap();
    let port_lease = reserve_matter_port();
    let port = port_lease.local_addr().unwrap().port();
    let options = BridgeOptions {
        store: &store,
        identity: &identity,
        port,
    };
    let peers = controlled_login(&store, FIRST_UID);
    let management = Management::new(
        peers.auth.bridge_status().unwrap(),
        directory.path().into(),
        port,
    );
    let account = BridgeAccount::new(xiaomi.clone(), &management).unwrap();
    let scope_confirmed = Event::new();
    let finished = Event::new();
    let stopping = finished.listen();
    let active = RefCell::new(None);
    let starts = Cell::new(0);
    let shutdowns = Cell::new(0);
    let opens = RefCell::new(Vec::new());
    let (send, sent) = async_channel::unbounded();
    let (respond, response) = async_channel::unbounded();
    let bridge = account.run(
        options,
        || {
            let uid = xiaomi.current_snapshot().record.unwrap().uid;
            let (announce, events) = flume::unbounded();
            let (discovery, driver) = Discovery::with_events(events);
            let mut source = if uid == FIRST_UID {
                AppSource::new(&store, Some(outlet()))
            } else {
                AppSource::from_account(&store, discovery.clone())
            };
            let late_read = source.physical.as_ref().map(|device| {
                source.confirm_all();
                source.read_power(false);
                device.set_availability(Availability::Available);
                source.power_read(OLD_OUTLET, true)
            });
            let handle = source.handle.clone();
            let receiver = source.receivers.pop();
            management.update_adapter(handle.diagnostics());
            starts.set(starts.get() + 1);
            *active.borrow_mut() = Some((handle.clone(), source.physical.clone(), late_read));
            let confirm = scope_confirmed.listen();
            let count = &shutdowns;
            let send = send.clone();
            let response = response.clone();
            let network = async move {
                let _guard = CountDrop(count);
                let commands = async {
                    if let Some(mut receiver) = receiver {
                        while let Some(DeviceRequest::Power(request)) =
                            receiver.next_operation().await
                        {
                            send.try_send(request.target).unwrap();
                            response.recv().await.unwrap();
                            request.accept().unwrap();
                        }
                    }
                    future::pending().await
                };
                let catalog = async {
                    if uid == SECOND_UID {
                        confirm.await;
                        let mut changes = discovery.subscribe();
                        let event = source.rematch_home(Scope {
                            uid,
                            home_id: "new-home".into(),
                        });
                        let new_device = PhysicalDeviceDescription::new(
                            DeviceKey::new("xiaomi", NEXT_OUTLET),
                            "Next Outlet",
                            outlet().functions().to_vec(),
                        )
                        .unwrap();
                        source.describe(new_device);
                        source.confirm_all();
                        announce.send(event).unwrap();
                        changes.changed().await.unwrap();
                        source.stage();
                        while source
                            .handle
                            .configuration()
                            .device(&DeviceKey::new("xiaomi", NEXT_OUTLET))
                            .is_none()
                        {
                            future::yield_now().await;
                        }
                        source.power_read(NEXT_OUTLET, false)();
                    }
                    future::pending().await
                };
                future::or(future::or(commands, catalog), async {
                    driver.run().await?;
                    future::pending().await
                })
                .await
            };
            Ok((handle, async { Ok(()) }, network))
        },
        future::or(
            async {
                stopping.await;
                Ok(())
            },
            listener.serve(
                &management,
                &peers.auth,
                || account.credentials_changed(),
                async || account.wait_for_logout().await,
            ),
        ),
        |event| {
            if let PairingEvent::Opened { qr_payload, .. } = event {
                opens.borrow_mut().push(qr_payload);
            }
            Ok(())
        },
    );

    let controller = async {
        let mut terminal = Client::connect(directory.path()).await.unwrap();
        assert_waiting(&mut terminal, Phase::WaitingForLogin).await;
        assert_eq!(starts.get(), 0);

        let old_endpoint = if paired {
            commit_login(&xiaomi, FIRST_UID, "restored-access");
            account.credentials_changed();
            assert_pairing(&mut terminal, &opens, true, 1).await;
            let endpoint = store
                .devices()
                .load_configuration()
                .unwrap()
                .device(outlet().key())
                .unwrap()
                .endpoint;
            logout(&mut terminal).await;
            assert_eq!(shutdowns.get(), 1);
            UdpSocket::bind(matter_address(port))
                .expect("Matter must release its port before acknowledging logout");
            commit_login(&xiaomi, FIRST_UID, "renewed-access");
            account.credentials_changed();
            assert_pairing(&mut terminal, &opens, true, 2).await;
            assert_eq!(store.matter().get(FABRIC_KEY).unwrap(), fabric);
            logout(&mut terminal).await;
            assert_eq!(shutdowns.get(), 2);
            endpoint
        } else {
            let scanner = start_login(directory.path()).await;
            wait_for_test_signal(peers.token_started.clone()).await;
            assert!(matches!(
                command(&mut terminal, Request::Logout).await,
                Err(Failure::Auth(AuthFailure::Busy(AuthOperation::Login)))
            ));
            let report = status(&mut terminal).await;
            assert_eq!(report.phase, Phase::WaitingForLogin);
            assert_eq!(report.active_auth, Some(AuthOperation::Login));
            drop(scanner);
            assert!(matches!(
                check_after_login(&mut terminal).await,
                Err(Failure::Auth(AuthFailure::Incomplete(_)))
            ));
            peers.token_release.send(()).unwrap();
            assert!(xiaomi.load().unwrap().is_none());

            let scanner = start_login(directory.path()).await;
            wait_for_test_signal(peers.certificate_started.clone()).await;
            assert_eq!(xiaomi.load().unwrap().unwrap().uid, FIRST_UID);
            assert_pairing(&mut terminal, &opens, paired, 1).await;
            let old_endpoint = store
                .devices()
                .load_configuration()
                .unwrap()
                .device(outlet().key())
                .unwrap()
                .endpoint;
            let (old_source, old_device, late_read) = active.borrow_mut().take().unwrap();
            let old_app = Rc::new(App::open(old_source.clone(), store.clone()));
            let old_device = old_device.unwrap();
            drop(scanner);
            assert!(matches!(
                command(&mut terminal, Request::Check).await,
                Err(Failure::Auth(AuthFailure::Busy(AuthOperation::Login)))
            ));
            peers.certificate_release.send(()).unwrap();
            wait_for_test_signal(peers.certificate_finished.clone()).await;
            while xiaomi
                .current_snapshot()
                .record
                .unwrap()
                .hub
                .unwrap()
                .certificate_pem
                .is_none()
            {
                Timer::after(Duration::from_millis(1)).await;
            }
            assert!(matches!(
                check_after_login(&mut terminal).await.unwrap(),
                Response::Auth(AuthOutcome::Report(_))
            ));

            // A check and a committed same-account login both keep the live instance.
            xiaomi.stop_ha_refresh().unwrap();
            assert!(matches!(
                command(&mut terminal, Request::Check).await,
                Err(Failure::Auth(AuthFailure::Incomplete(_)))
            ));
            assert!(matches!(
                old_source.diagnostics().auth.ha,
                crate::xiaomi::auth::AuthenticationState::SignInRequired(_)
            ));
            commit_login(&xiaomi, FIRST_UID, "updated-access");
            account.credentials_changed();
            assert!(matches!(
                old_source.diagnostics().auth.ha,
                crate::xiaomi::auth::AuthenticationState::Checking
            ));
            assert_pairing(&mut terminal, &opens, paired, 1).await;
            assert_eq!(starts.get(), 1);

            let mut controlling = Client::connect(directory.path()).await.unwrap();
            old_device.set_availability(Availability::Available);
            let mut sent_control = pin!(command(&mut controlling, old_control()));
            assert!(
                future::or(
                    async {
                        let _ = sent_control.as_mut().await;
                        panic!("control ended early")
                    },
                    async { sent.recv().await.unwrap() }
                )
                .await
            );
            let old_function = &old_device.functions()[0];
            let mut queued = pin!(old_function.execute(Command::Off));
            assert!(poll_once(queued.as_mut()).await.is_none());

            future::zip(
                async {
                    logout(&mut terminal).await;
                    assert_eq!(shutdowns.get(), 1);
                    UdpSocket::bind(matter_address(port))
                        .expect("Matter must release its port before acknowledging logout");
                },
                async {
                    while xiaomi.current_snapshot().record.is_some() {
                        Timer::after(Duration::from_millis(1)).await;
                    }
                    assert!(!old_source.has_scope());
                    assert!(
                        old_app
                            .configuration_access(&old_app.current())
                            .descriptions
                            .is_empty()
                    );
                    assert!(old_app.rename(outlet().key(), "Late old name").is_err());
                    assert!(queued.await.is_err());
                    assert!(matches!(
                        old_function.execute(Command::On).await,
                        Err(CommandError::Cancelled)
                    ));
                    late_read.unwrap()();
                    assert_eq!(old_function.snapshot().power(), Some(Power::Off));
                    respond.try_send(()).unwrap();
                },
            )
            .await;
            assert!(matches!(sent_control.await, Err(Failure::Device(_))));
            assert!(sent.try_recv().is_err());
            assert_waiting(&mut terminal, Phase::WaitingForLogin).await;
            login(&mut terminal).await;
            assert_pairing(&mut terminal, &opens, paired, 2).await;
            assert!(matches!(
                command(
                    &mut terminal,
                    Request::Show {
                        device: OLD_OUTLET.into(),
                        verbose: false
                    }
                )
                .await
                .unwrap(),
                Response::Device(DeviceResult::Show(_))
            ));
            logout(&mut terminal).await;
            assert_eq!(shutdowns.get(), 2);

            old_endpoint
        };

        commit_login(&xiaomi, SECOND_UID, "next-access");
        account.credentials_changed();
        loop {
            let report = status(&mut terminal).await;
            assert!(report.counts.is_none());
            if report.phase == Phase::WaitingForHome {
                break;
            }
            assert_eq!(report.phase, Phase::PreparingDevices);
            future::yield_now().await;
        }
        assert_waiting(&mut terminal, Phase::WaitingForHome).await;
        scope_confirmed.notify(usize::MAX);
        assert_pairing(&mut terminal, &opens, paired, 3).await;
        let Response::Device(DeviceResult::List(list)) = command(
            &mut terminal,
            Request::List {
                filter: Default::default(),
                expand: false,
            },
        )
        .await
        .unwrap() else {
            panic!("expected device list")
        };
        assert!(list.devices.iter().any(|d| d.did == NEXT_OUTLET));
        assert!(!list.devices.iter().any(|d| d.did == OLD_OUTLET));
        assert!(matches!(
            command(&mut terminal, old_control()).await,
            Err(Failure::Device(_))
        ));
        if !paired {
            let configuration = store.devices().load_configuration().unwrap();
            let new_endpoint = configuration
                .device(&DeviceKey::new("xiaomi", NEXT_OUTLET))
                .unwrap()
                .endpoint;
            let parts = running_parts(port).await;
            assert!(
                parts.contains(&new_endpoint) && !parts.contains(&old_endpoint),
                "{parts:?}"
            );
        }
        assert_eq!(store.load_identity().unwrap(), identity);
        assert_eq!(store.matter().get(FABRIC_KEY).unwrap(), fabric);
        finished.notify(usize::MAX);
    };
    future::or(
        async {
            future::zip(
                async {
                    if let Err(error) = bridge.await {
                        panic!(
                            "bridge failed after {} starts and {} stops: {error}",
                            starts.get(),
                            shutdowns.get()
                        );
                    }
                },
                controller,
            )
            .await;
        },
        async {
            async_io::Timer::after(Duration::from_secs(20)).await;
            panic!(
                "account changes timed out: {} starts, {} stops",
                starts.get(),
                shutdowns.get()
            );
        },
    )
    .await;
}

struct CountDrop<'a>(&'a Cell<usize>);

impl Drop for CountDrop<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

fn commit_login(store: &XiaomiStore, uid: &str, access_token: &str) {
    let mut record = xiaomi_credentials(uid);
    record.ha.authorization.tokens.access_token = access_token.into();
    store
        .commit_login(
            &record.recovery.credentials,
            &record.mijia,
            &record.ha.client_uuid,
            &record.ha.authorization,
        )
        .unwrap();
}

async fn command(client: &mut Client, request: Request) -> Result<Response, Failure> {
    match client
        .execute(&request, async |challenge| {
            assert_eq!(request, Request::Login);
            assert!(!challenge.url.is_empty());
            Ok(())
        })
        .await
    {
        Ok(response) => Ok(response),
        Err(ClientError::Service(failure)) => Err(failure),
        Err(error) => panic!("management connection failed: {error:?}"),
    }
}

async fn status(client: &mut Client) -> Box<crate::management::bridge::Status> {
    let Response::Status(report) = command(client, Request::Status { verbose: false })
        .await
        .unwrap()
    else {
        panic!("expected status")
    };
    report
}

fn old_control() -> Request {
    Request::SetPower {
        target: Target {
            device: OLD_OUTLET.into(),
            function: Some("outlet:2".into()),
        },
        on: true,
    }
}

async fn assert_waiting(client: &mut Client, phase: Phase) {
    assert!(
        matches!(command(client,Request::OpenPairing).await,Err(Failure::Pairing(PairingFailure::Waiting(state))) if state==phase)
    );
    assert!(
        matches!(command(client,old_control()).await,Err(Failure::Waiting(state)) if state==phase)
    );
}

async fn logout(client: &mut Client) {
    assert!(matches!(
        command(client, Request::Logout).await.unwrap(),
        Response::Auth(AuthOutcome::LoggedOut)
    ));
}

async fn login(client: &mut Client) {
    assert!(matches!(
        command(client, Request::Login).await.unwrap(),
        Response::Auth(AuthOutcome::Report(_))
    ));
}

async fn start_login(directory: &Path) -> BufReader<Async<UnixStream>> {
    let mut stream = BufReader::new(
        Async::<UnixStream>::connect(directory.join(SOCKET_FILE_NAME))
            .await
            .unwrap(),
    );
    let mut line = String::new();
    stream.read_line(&mut line).await.unwrap();
    assert_eq!(line, "migate/2\n");
    stream
        .get_mut()
        .write_all(b"{\"operation\":\"login\"}\n")
        .await
        .unwrap();
    line.clear();
    stream.read_line(&mut line).await.unwrap();
    let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert!(frame["challenge"]["url"].is_string());
    stream
}

async fn check_after_login(client: &mut Client) -> Result<Response, Failure> {
    loop {
        let result = command(client, Request::Check).await;
        if !matches!(
            result,
            Err(Failure::Auth(AuthFailure::Busy(AuthOperation::Login)))
        ) {
            return result;
        }
        Timer::after(Duration::from_millis(1)).await;
    }
}

async fn assert_pairing(
    client: &mut Client,
    opens: &RefCell<Vec<String>>,
    paired: bool,
    starts: usize,
) {
    loop {
        let current = match command(client, Request::Pairing).await {
            Ok(Response::Pairing(pairing)) => pairing,
            Err(Failure::Pairing(PairingFailure::Waiting(_))) => {
                Timer::after(Duration::from_millis(10)).await;
                continue;
            }
            _ => panic!("expected current Matter window"),
        };
        let Response::Pairing(reopened) = command(client, Request::OpenPairing).await.unwrap()
        else {
            panic!("expected Matter window")
        };
        if paired {
            assert_eq!(current.window, Window::Paired);
            assert_eq!(reopened.window, Window::Paired);
            assert!(opens.borrow().is_empty());
        } else {
            let opened = opens.borrow();
            assert_eq!(opened.len(), starts);
            assert_eq!(current.qr_payload.unwrap(), opened[starts - 1]);
            assert_eq!(reopened.qr_payload.unwrap(), opened[starts - 1]);
        }
        break;
    }
}

#[test]
fn invalid_hub_key_requires_explicit_logout_before_same_session_login() {
    use crate::{
        storage::tests::XiaomiTestFixture,
        xiaomi::auth::tests::login_peer::{Failure as PeerFailure, make_peers, previous_record},
    };

    let directory = tempfile::tempdir_in("/tmp").unwrap();
    let instance = InstanceLock::acquire(directory.path()).unwrap();
    let listener = Listener::bind(&instance).unwrap();
    let store = Store::open(directory.path()).unwrap();
    let identity = store.load_identity().unwrap();
    store_test_fabric(&store);
    let fabric = store.matter().get(FABRIC_KEY).unwrap().unwrap();
    let mut record = previous_record();
    record.hub.as_mut().unwrap().private_key_pem = "invalid".into();
    store.xiaomi().fixture_replace(&record).unwrap();

    let peers = make_peers(&store, PeerFailure::None);
    let management = Management::new(
        peers.auth.bridge_status().unwrap(),
        directory.path().into(),
        0,
    );
    let account = BridgeAccount::new(store.xiaomi(), &management).unwrap();
    let sessions = listener.serve(
        &management,
        &peers.auth,
        || account.credentials_changed(),
        async || account.wait_for_logout().await,
    );
    let client = async {
        let mut terminal = Client::connect(directory.path()).await.unwrap();
        assert_eq!(status(&mut terminal).await.phase, Phase::CorruptCredentials);
        assert_waiting(&mut terminal, Phase::CorruptCredentials).await;
        for request in [Request::Check, Request::Login] {
            assert!(matches!(
                command(&mut terminal, request).await,
                Err(Failure::Auth(AuthFailure::CorruptCredentials))
            ));
        }
        assert_eq!(peers.request_count(), 0);
        assert_eq!(store.xiaomi().load().unwrap(), Some(record));
        logout(&mut terminal).await;
        assert!(store.xiaomi().load().unwrap().is_none());
        login(&mut terminal).await;
        assert!(store.xiaomi().load().unwrap().is_some());
        assert_eq!(store.load_identity().unwrap(), identity);
        assert_eq!(store.matter().get(FABRIC_KEY).unwrap().unwrap(), fabric);
        Ok(())
    };
    block_on(future::or(client, sessions)).unwrap();
}
