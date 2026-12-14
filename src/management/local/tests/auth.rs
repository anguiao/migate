use super::*;
use crate::management::bridge::{AuthFailure, AuthOperation, Phase};
use crate::xiaomi::auth::tests::login_peer::wait_for_test_signal;
use std::cell::Cell;

#[test]
fn challenge_is_private_and_only_uncommitted_login_is_cancelled() {
    for committed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let lock = InstanceLock::acquire(dir.path()).unwrap();
        let listener = Listener::bind(&lock).unwrap();
        let store = Store::open(dir.path()).unwrap();
        let peers = make_peers(
            &store,
            if committed {
                PeerFailure::CertificatePending
            } else {
                PeerFailure::TokenPending
            },
        );
        let management =
            Management::new(peers.auth.bridge_status().unwrap(), dir.path().into(), 5540);
        let changes = Cell::new(0);
        run(future::or(
            async {
                listener
                    .serve(
                        &management,
                        &peers.auth,
                        || changes.set(changes.get() + 1),
                        async || panic!(),
                    )
                    .await
                    .unwrap()
            },
            async {
                let mut client = Client::connect(dir.path()).await.unwrap();
                let mut other = Client::connect(dir.path()).await.unwrap();
                let received = Cell::new(false);
                let started = if committed {
                    peers.certificate_started.clone()
                } else {
                    peers.token_started.clone()
                };
                future::or(
                    async {
                        let _ = client
                            .execute(&Request::Login, async |qr| {
                                assert!(qr.url.contains("qr-secret"));
                                received.set(true);
                                Ok(())
                            })
                            .await;
                        panic!("login finished too soon")
                    },
                    async {
                        wait_for_test_signal(started).await;
                        let Response::Status(status) = other
                            .execute(&Request::Status { verbose: true }, async |_| panic!())
                            .await
                            .unwrap()
                        else {
                            panic!()
                        };
                        assert_eq!(status.active_auth, Some(AuthOperation::Login));
                        assert!(!serde_json::to_string(&status).unwrap().contains("secret"));
                        assert!(matches!(
                            other.execute(&Request::Check, async |_| panic!()).await,
                            Err(ClientError::Service(Failure::Auth(AuthFailure::Busy(
                                AuthOperation::Login
                            ))))
                        ));
                    },
                )
                .await;
                assert!(received.get() && client.submitted() && !client.connected());
                if committed {
                    peers.certificate_release.send(()).unwrap();
                }
                loop {
                    let Response::Status(status) = other
                        .execute(&Request::Status { verbose: false }, async |_| panic!())
                        .await
                        .unwrap()
                    else {
                        panic!()
                    };
                    if status.active_auth.is_none() {
                        break;
                    }
                }
                if !committed {
                    peers.token_release.send(()).unwrap();
                }
                assert_eq!(changes.get(), if committed { 2 } else { 0 });
                assert_eq!(store.xiaomi().load().unwrap().is_some(), committed);
                assert!(matches!(
                    other
                        .execute(
                            &Request::Show {
                                device: "abc".into(),
                                verbose: false
                            },
                            async |_| panic!()
                        )
                        .await,
                    Err(ClientError::Service(Failure::Waiting(
                        Phase::WaitingForLogin
                    )))
                ));
            },
        ));
    }
}

#[test]
fn logout_waits_for_retirement_then_the_same_client_can_login() {
    use crate::management::bridge::{AuthOutcome, PairingFailure};
    let dir = tempfile::tempdir().unwrap();
    let lock = InstanceLock::acquire(dir.path()).unwrap();
    let listener = Listener::bind(&lock).unwrap();
    let store = Store::open(dir.path()).unwrap();
    let peers = make_peers(&store, PeerFailure::None);
    let management = Management::new(peers.auth.bridge_status().unwrap(), dir.path().into(), 5540);
    let (tx, rx) = async_channel::bounded(1);
    let retired = Cell::new(false);
    run(future::or(
        async {
            listener
                .serve(
                    &management,
                    &peers.auth,
                    || {
                        if store.xiaomi().load().unwrap().is_none() {
                            management.wait_for_login();
                        } else {
                            management.prepare_devices();
                        }
                    },
                    async || {
                        rx.recv().await.unwrap();
                        retired.set(true);
                    },
                )
                .await
                .unwrap()
        },
        async {
            let mut client = Client::connect(dir.path()).await.unwrap();
            let mut observer = Client::connect(dir.path()).await.unwrap();
            future::zip(
                async {
                    assert!(matches!(
                        client.execute(&Request::Logout, async |_| panic!()).await,
                        Ok(Response::Auth(AuthOutcome::LoggedOut))
                    ));
                    assert!(retired.get());
                },
                async {
                    loop {
                        let Response::Status(status) = observer
                            .execute(&Request::Status { verbose: false }, async |_| panic!())
                            .await
                            .unwrap()
                        else {
                            panic!()
                        };
                        if status.active_auth == Some(AuthOperation::Logout) {
                            break;
                        }
                    }
                    tx.send(()).await.unwrap();
                },
            )
            .await;
            assert!(matches!(
                client
                    .execute(&Request::OpenPairing, async |_| panic!())
                    .await,
                Err(ClientError::Service(Failure::Pairing(
                    PairingFailure::Waiting(Phase::WaitingForLogin)
                )))
            ));
            let mut challenges = 0;
            assert!(matches!(
                client
                    .execute(&Request::Login, async |_| {
                        challenges += 1;
                        Ok(())
                    })
                    .await,
                Ok(Response::Auth(AuthOutcome::Report(_)))
            ));
            assert_eq!(challenges, 1);
            let Response::Status(status) = client
                .execute(&Request::Status { verbose: false }, async |_| panic!())
                .await
                .unwrap()
            else {
                panic!()
            };
            assert_eq!(status.phase, Phase::PreparingDevices);
        },
    ));
}

#[test]
fn queued_status_waits_for_login_and_does_not_hide_eof() {
    use crate::management::bridge::AuthOutcome;
    for close in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let lock = InstanceLock::acquire(dir.path()).unwrap();
        let listener = Listener::bind(&lock).unwrap();
        let store = Store::open(dir.path()).unwrap();
        let peers = make_peers(&store, PeerFailure::TokenPending);
        let management =
            Management::new(peers.auth.bridge_status().unwrap(), dir.path().into(), 5540);
        run(future::or(
            async {
                listener
                    .serve(
                        &management,
                        &peers.auth,
                        || management.prepare_devices(),
                        async || panic!(),
                    )
                    .await
                    .unwrap()
            },
            async {
                let mut client = Client::connect(dir.path()).await.unwrap();
                let stream = client.stream.as_mut().unwrap();
                stream
                    .get_mut()
                    .write_all(&protocol::encode(&Request::Login).unwrap())
                    .await
                    .unwrap();
                assert!(matches!(
                    read_frame::<Frame>(stream, u64::MAX).await.unwrap(),
                    Some(Frame::Challenge(_))
                ));
                wait_for_test_signal(peers.token_started.clone()).await;
                stream
                    .get_mut()
                    .write_all(&protocol::encode(&Request::Status { verbose: false }).unwrap())
                    .await
                    .unwrap();
                let mut observer = Client::connect(dir.path()).await.unwrap();
                if close {
                    // Pipeline more than one request limit in valid frames. A
                    // server that leaves them on the socket can apply backpressure.
                    let frame = protocol::encode(&Request::Status { verbose: false }).unwrap();
                    let batch = frame.repeat(REQUEST_LIMIT as usize / frame.len() + 1);
                    let mut pending = batch.as_slice();
                    while !pending.is_empty() {
                        // Give the server a turn to drain any read-ahead buffer.
                        observer
                            .execute(&Request::Status { verbose: false }, async |_| panic!())
                            .await
                            .unwrap();
                        match std::io::Write::write(&mut stream.get_ref().get_ref(), pending) {
                            Ok(0) => panic!("unexpected write zero"),
                            Ok(n) => pending = &pending[n..],
                            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                            Err(e) => panic!("{e}"),
                        }
                    }
                    drop(client);
                    // The mock token request itself times out after one second.
                    // Cancellation must win before that independent failure.
                    let cancelled = async {
                        loop {
                            let Response::Status(status) = observer
                                .execute(&Request::Status { verbose: false }, async |_| panic!())
                                .await
                                .unwrap()
                            else {
                                panic!()
                            };
                            if status.active_auth.is_none() {
                                break;
                            }
                        }
                    };
                    future::or(cancelled, async {
                        Timer::after(Duration::from_millis(500)).await;
                        panic!("queued requests hid the client disconnect");
                    })
                    .await;
                    peers.token_release.send(()).unwrap();
                } else {
                    peers.token_release.send(()).unwrap();
                    assert!(matches!(
                        read_frame::<Frame>(stream, u64::MAX).await.unwrap(),
                        Some(Frame::Success(Response::Auth(AuthOutcome::Report(_))))
                    ));
                    let Some(Frame::Success(Response::Status(status))) =
                        read_frame::<Frame>(stream, u64::MAX).await.unwrap()
                    else {
                        panic!()
                    };
                    assert_eq!(status.phase, Phase::PreparingDevices);
                    assert!(status.active_auth.is_none());
                }
                assert_eq!(store.xiaomi().load().unwrap().is_some(), !close);
            },
        ));
    }
}
