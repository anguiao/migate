use super::*;
use crate::{
    config::AuthCommand,
    storage::{Store, tests::XiaomiTestFixture},
    terminal::management::{Output, Session, read_foreground},
    xiaomi::{
        auth::tests::login_peer::{Failure, make_peers, previous_record, wait_for_test_signal},
        cloud::CloudClient,
        tests::support::ReceivedRequest,
    },
};
use async_io::{Async, Timer};
use futures_lite::{
    future::{self, block_on},
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
};
use rusqlite::Connection;
use std::{
    cell::Cell,
    future::Future,
    net::Shutdown,
    os::unix::net::UnixStream,
    pin::pin,
    sync::{atomic::Ordering, mpsc::Receiver},
    time::Duration,
};

async fn wait_for_requests(receiver: &Receiver<ReceivedRequest>, expected: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    for _ in 0..expected {
        loop {
            if receiver.try_recv().is_ok() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for a test request"
            );
            async_io::Timer::after(Duration::from_millis(1)).await;
        }
    }
}

#[test]
fn cancelling_before_commit_reports_local_state_and_preserves_old_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let previous = previous_record();
    store.xiaomi().fixture_replace(&previous).unwrap();
    let peers = make_peers(&store, Failure::TokenPending);
    let mut output = Vec::new();
    block_on(async {
        let interrupted = future::or(
            async {
                login(
                    &peers.auth,
                    Path::new("migate"),
                    Path::new("/data"),
                    &mut output,
                )
                .await
                .map(|_| false)
            },
            async {
                wait_for_test_signal(peers.token_started.clone()).await;
                Ok::<_, crate::RuntimeError>(true)
            },
        )
        .await
        .unwrap();
        assert!(interrupted);
        wait_for_requests(&peers.account, 10).await;
        wait_for_requests(&peers.mijia, 1).await;
        wait_for_requests(&peers.ha, 1).await;
        report_local_status(
            &peers.auth,
            Path::new("migate"),
            Path::new("/data"),
            &mut output,
        )
        .await
        .unwrap();
        assert!(peers.account.try_recv().is_err());
        assert!(peers.mijia.try_recv().is_err());
        assert!(peers.ha.try_recv().is_err());
    });
    peers.token_release.send(()).unwrap();
    peers
        .token_finished
        .recv_timeout(Duration::from_secs(2))
        .unwrap();
    assert_eq!(store.xiaomi().load().unwrap(), Some(previous));
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("Xiaomi account: uid (cn)."), "{output}");
    assert!(output.contains("Mijia session: checking."), "{output}");
    assert!(output.contains("HA OAuth: sign-in required."), "{output}");
    assert!(
        output.contains("Gateway certificate: valid until"),
        "{output}"
    );
    assert!(!output.contains("Mijia session: available."));
    assert!(!output.contains("HA OAuth: available."));
    for secret in [
        "pass-old",
        "service-old",
        "access-old",
        "pass-new",
        "ticket=",
    ] {
        assert!(!output.contains(secret));
    }
}

#[test]
fn cancelling_during_certificate_request_reports_saved_credentials_and_check_can_resume() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let peers = make_peers(&store, Failure::CertificatePending);
    let mut output = Vec::new();
    block_on(async {
        let interrupted = future::or(
            async {
                login(
                    &peers.auth,
                    Path::new("migate"),
                    Path::new("/data"),
                    &mut output,
                )
                .await
                .map(|_| false)
            },
            async {
                wait_for_test_signal(peers.certificate_started.clone()).await;
                Ok::<_, crate::RuntimeError>(true)
            },
        )
        .await
        .unwrap();
        assert!(interrupted);
        wait_for_requests(&peers.account, 10).await;
        wait_for_requests(&peers.mijia, 1).await;
        wait_for_requests(&peers.ha, 3).await;
        report_local_status(
            &peers.auth,
            Path::new("migate"),
            Path::new("/data"),
            &mut output,
        )
        .await
        .unwrap();
        assert!(peers.account.try_recv().is_err());
        assert!(peers.mijia.try_recv().is_err());
        assert!(peers.ha.try_recv().is_err());
    });
    let saved = store.xiaomi().load().unwrap().unwrap();
    assert_eq!(saved.recovery.credentials.pass_token(), "pass-new");
    assert_eq!(saved.mijia.service_token(), "service-new");
    assert_eq!(saved.ha.authorization.tokens.access_token, "access-new");
    let hub = saved.hub.as_ref().unwrap();
    assert!(!hub.virtual_did.is_empty() && !hub.private_key_pem.is_empty());
    assert!(hub.certificate_pem.is_none());
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("Xiaomi account: uid (cn)."), "{output}");
    assert!(output.contains("Mijia session: checking."), "{output}");
    assert!(output.contains("HA OAuth: checking."), "{output}");
    assert!(
        output.contains("Gateway certificate: not prepared."),
        "{output}"
    );
    assert!(output.contains("auth check"), "{output}");
    assert!(!output.contains("Mijia session: available."));
    assert!(!output.contains("HA OAuth: available."));
    for secret in [
        "pass-new",
        "service-new",
        "access-new",
        "refresh-new",
        "code-secret",
        "ticket=",
        "-----BEGIN",
    ] {
        assert!(!output.contains(secret));
    }
    peers.certificate_release.send(()).unwrap();
    block_on(wait_for_test_signal(peers.certificate_finished.clone()));
    assert_eq!(store.xiaomi().load().unwrap(), Some(saved.clone()));
    let report = block_on(peers.auth.check()).unwrap();
    assert!(report.is_success(), "{report:?}");
    let updated = store.xiaomi().load().unwrap().unwrap();
    assert_eq!(updated.hub.as_ref().unwrap().virtual_did, hub.virtual_did);
    assert_eq!(
        updated.hub.as_ref().unwrap().private_key_pem,
        hub.private_key_pem
    );
    assert!(updated.hub.unwrap().certificate_pem.is_some());
}

#[test]
fn terminal_displays_qr_and_purpose_without_manual_callback_or_ticket_text() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let peers = make_peers(&store, Failure::None);
    let mut output = Vec::new();
    let result = block_on(login(
        &peers.auth,
        Path::new("migate"),
        Path::new("/data"),
        &mut output,
    ));
    assert!(result.is_ok(), "{result:?}");
    let output = String::from_utf8(output).unwrap();
    assert!(
        output.contains("device HTTP")
            && output.contains("cloud MQTT")
            && output.contains("gateway certificate")
    );
    assert!(
        output.contains("Scan this QR code")
            && output.contains("seconds")
            && output.contains("Waiting for scan")
    );
    assert!(output.contains('█'));
    assert!(
        !output.contains("Paste")
            && !output.contains("homeassistant.local")
            && !output.contains("ticket=")
    );
}

#[test]
fn terminal_login_failures_report_each_stage_with_one_recovery_hint() {
    for (failure, stage) in [
        (Failure::Verification, "HA OAuth authorization"),
        (Failure::QrVerification, "QR request"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut previous = previous_record();
        if failure == Failure::QrVerification {
            previous.recovery.stop = None;
            previous.ha.stopped = false;
        }
        store.xiaomi().fixture_replace(&previous).unwrap();
        let peers = make_peers(&store, failure);
        assert!(peers.auth.local_status().unwrap().login_failure.is_none());
        let mut output = Vec::new();
        let result = block_on(login(
            &peers.auth,
            Path::new("migate"),
            Path::new("/data"),
            &mut output,
        ));
        assert!(result.is_err(), "{stage}");
        let output = String::from_utf8(output).unwrap();
        assert!(
            output.contains(&format!("Login failed during {stage}:")),
            "{output}"
        );
        assert!(
            output.contains("Complete the requested verification at https://www.mi.com/"),
            "{output}"
        );
        assert!(
            output.contains("Sign in with:\n  'migate' --data-dir '/data' auth login"),
            "{output}"
        );
        assert_eq!(
            output
                .matches("Complete the requested verification")
                .count(),
            1,
            "{output}"
        );
        if failure == Failure::QrVerification {
            assert!(!output.contains("Scan this QR code"), "{output}");
        }
        assert!(output.contains("may not prevent another verification"));
        assert!(!output.contains("verify-secret"), "{output}");
        assert_eq!(store.xiaomi().load().unwrap(), Some(previous));
    }
}

#[test]
fn login_recommends_logout_only_for_a_different_scanned_account() {
    for (reason, recommends_logout) in [
        (FailureReason::DifferentScannedAccount, true),
        (FailureReason::AccountIdentityMismatch, false),
    ] {
        let mut report = AuthReport::not_signed_in(0);
        report.login_failure = Some(LoginFailure {
            stage: "Account verification",
            reason,
        });
        let output = format_report(&report, 0, Path::new("migate"), Path::new("/data"));
        assert_eq!(
            output.contains("auth logout"),
            recommends_logout,
            "{output}"
        );
    }
}

#[test]
fn terminal_reports_qr_render_failure_with_existing_status() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let previous = previous_record();
    store.xiaomi().fixture_replace(&previous).unwrap();
    let peers = make_peers(&store, Failure::LongQr);
    let mut output = Vec::new();
    let result = block_on(login(
        &peers.auth,
        Path::new("migate"),
        Path::new("/data"),
        &mut output,
    ));
    assert!(result.is_err());
    let output = String::from_utf8(output).unwrap();
    assert!(
        output.contains("Login failed during QR display"),
        "{output}"
    );
    assert!(output.contains("Xiaomi account: uid (cn)."), "{output}");
    assert!(!output.contains("ticket="));
    assert_eq!(store.xiaomi().load().unwrap(), Some(previous));
}

#[test]
fn terminal_identifies_failed_credential_commit_and_shows_old_status() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let previous = previous_record();
    store.xiaomi().fixture_replace(&previous).unwrap();
    Connection::open(store.path()).unwrap().execute_batch(
        "CREATE TRIGGER fail_login BEFORE INSERT ON xiaomi_mijia_session BEGIN SELECT RAISE(ABORT, 'test failure'); END;"
    ).unwrap();
    let peers = make_peers(&store, Failure::None);
    let mut output = Vec::new();
    let result = block_on(login(
        &peers.auth,
        Path::new("migate"),
        Path::new("/data"),
        &mut output,
    ));
    assert!(result.is_err());
    let output = String::from_utf8(output).unwrap();
    assert!(
        output.contains("Login failed during credential commit"),
        "{output}"
    );
    assert!(output.contains("Xiaomi account: uid (cn)."), "{output}");
    assert_eq!(store.xiaomi().load().unwrap(), Some(previous));
}

fn terminal_socket_pair() -> (Async<UnixStream>, Async<UnixStream>) {
    let (server, client) = UnixStream::pair().unwrap();
    (Async::new(server).unwrap(), Async::new(client).unwrap())
}

async fn foreground_login(
    online: &OnlineAuth<'_>,
    socket: &Async<UnixStream>,
    on_credentials: impl Fn(),
) {
    let mut writer = socket;
    let mut output = Output::terminal(&mut writer);
    read_foreground(BufReader::new(socket), async |words, session| {
        assert_eq!(words, ["auth", "login"]);
        online
            .execute(
                AuthCommand::Login,
                session,
                &mut output,
                &on_credentials,
                async || panic!("unexpected logout"),
            )
            .await?;
        Ok(())
    })
    .await
    .unwrap();
}

async fn wait_for_qr(socket: &Async<UnixStream>) -> String {
    let mut input = BufReader::new(socket);
    let mut output = String::new();
    let mut line = String::new();
    loop {
        assert_ne!(input.read_line(&mut line).await.unwrap(), 0);
        output.push_str(&line);
        if line.ends_with("Waiting for scan confirmation...\n") {
            return output;
        }
        line.clear();
    }
}

fn run_online_test(test: impl Future<Output = ()>) {
    block_on(future::or(test, async {
        Timer::after(Duration::from_secs(3)).await;
        panic!("online authentication test did not complete");
    }));
}

#[test]
fn foreground_eof_cancels_online_login_before_commit_and_other_sessions_get_busy() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let previous = previous_record();
    store.xiaomi().fixture_replace(&previous).unwrap();
    let peers = make_peers(&store, Failure::TokenPending);
    let online = OnlineAuth::new(&peers.auth, Path::new("migate"), directory.path());
    let (server, client) = terminal_socket_pair();
    let login = foreground_login(&online, &server, || panic!("cancelled login committed"));

    let concurrent = async {
        (&client).write_all(b"auth login\n").await.unwrap();
        let output = wait_for_qr(&client).await;
        assert!(output.contains("Scan this QR code"), "{output}");
        wait_for_test_signal(peers.token_started.clone()).await;

        let session = Session::default();
        let mut busy = Vec::new();
        for command in [AuthCommand::Login, AuthCommand::Check, AuthCommand::Logout] {
            let ok = online
                .execute(
                    command,
                    &session,
                    &mut Output::terminal(&mut busy),
                    || panic!("the other session changed credentials"),
                    async || panic!("the other session logged out"),
                )
                .await
                .unwrap();
            assert!(!ok);
        }
        let busy = String::from_utf8(busy).unwrap();
        assert_eq!(
            busy,
            "The auth login command is in progress. Please retry shortly.\n".repeat(3)
        );
        client.get_ref().shutdown(Shutdown::Write).unwrap();
    };
    run_online_test(async {
        future::zip(login, concurrent).await;
        peers.token_release.send(()).unwrap();
        assert_eq!(store.xiaomi().load().unwrap(), Some(previous));

        let mut output = Vec::new();
        assert!(
            online
                .execute(
                    AuthCommand::Logout,
                    &Session::default(),
                    &mut Output::terminal(&mut output),
                    || panic!("unexpected check or login"),
                    async || Ok(()),
                )
                .await
                .unwrap()
        );
        assert_eq!(output, b"Xiaomi credentials removed.\n");
    });
    assert!(store.xiaomi().load().unwrap().is_none());
}

#[test]
fn online_login_notifies_at_commit_and_continues_certificate_work_after_eof() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let peers = make_peers(&store, Failure::CertificatePending);
    let online = OnlineAuth::new(&peers.auth, Path::new("migate"), directory.path());
    let observed = Cell::new(0);
    let (server, client) = terminal_socket_pair();
    let on_credentials = || {
        let record = store.xiaomi().load().unwrap().unwrap();
        assert_eq!(record.mijia.service_token(), "service-new");
        assert_eq!(record.ha.authorization.tokens.access_token, "access-new");
        match observed.get() {
            0 => {
                assert!(!peers.certificate_started.load(Ordering::SeqCst));
                assert!(record.hub.is_none());
            }
            1 => assert!(record.hub.unwrap().certificate_pem.is_some()),
            _ => panic!("unexpected additional credential change"),
        }
        observed.set(observed.get() + 1);
    };
    run_online_test(async {
        let mut login = pin!(foreground_login(&online, &server, on_credentials));
        future::or(
            async {
                login.as_mut().await;
                panic!("login finished while the certificate response was held");
            },
            async {
                (&client).write_all(b"auth login\n").await.unwrap();
                wait_for_qr(&client).await;
                wait_for_test_signal(peers.certificate_started.clone()).await;
            },
        )
        .await;

        assert_eq!(observed.get(), 1);
        client.get_ref().shutdown(Shutdown::Write).unwrap();
        assert!(future::poll_once(login.as_mut()).await.is_none());
        peers.certificate_release.send(()).unwrap();
        login.await;
    });
    assert_eq!(observed.get(), 2);
    let saved = store.xiaomi().load().unwrap().unwrap();
    assert_eq!(saved.ha.authorization.tokens.access_token, "access-new");
    assert!(saved.hub.unwrap().certificate_pem.is_some());
}

#[test]
fn online_logout_keeps_a_failed_transaction_and_waits_for_stop_after_commit() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let previous = previous_record();
    store.xiaomi().fixture_replace(&previous).unwrap();
    let auth = AuthService::new(store.xiaomi(), CloudClient::new().unwrap()).unwrap();
    let online = OnlineAuth::new(&auth, Path::new("migate"), directory.path());
    let db = Connection::open(store.path()).unwrap();
    db.execute_batch("CREATE TRIGGER fail_logout BEFORE DELETE ON xiaomi_account BEGIN SELECT RAISE(ABORT, 'test cleanup failure'); END;").unwrap();
    let session = Session::default();
    let mut output = Vec::new();
    let ok = block_on(online.execute(
        AuthCommand::Logout,
        &session,
        &mut Output::terminal(&mut output),
        || panic!("unexpected check or login"),
        async || panic!("failed logout triggered cleanup"),
    ))
    .unwrap();
    assert!(!ok);
    assert!(
        String::from_utf8(output)
            .unwrap()
            .contains("Failed to delete Xiaomi credentials")
    );
    assert_eq!(store.xiaomi().load().unwrap(), Some(previous));
    db.execute_batch("DROP TRIGGER fail_logout;").unwrap();

    let (stopped, wait_for_stop) = flume::bounded(1);
    let mut output = Vec::new();
    run_online_test(async {
        let mut output = Output::terminal(&mut output);
        let mut logout = pin!(online.execute(
            AuthCommand::Logout,
            &session,
            &mut output,
            || panic!("unexpected check or login"),
            async || {
                assert!(store.xiaomi().load().unwrap().is_none());
                wait_for_stop.recv_async().await?;
                Ok(())
            },
        ));
        assert!(future::poll_once(logout.as_mut()).await.is_none());
        stopped.send(()).unwrap();
        assert!(logout.await.unwrap());
    });
    assert_eq!(output, b"Xiaomi credentials removed.\n");
    assert!(store.xiaomi().load().unwrap().is_none());
}
