use super::*;
use crate::{
    storage::{Store, tests::fixtures},
    xiaomi::{
        adapter::tests::app_source::AppSource,
        auth::tests::login_peer::{Failure, make_peers, wait_for_test_signal},
        capability::tests::source::SourceFixture,
    },
};
use futures_lite::future::{self, block_on};
use std::{cell::Cell, pin::pin};

#[test]
fn overview_prioritizes_unavailable_then_pending_devices_in_catalog_order() {
    let device = |did: &str, status, issues| Device {
        did: did.into(),
        name: did.into(),
        status,
        unsupported: false,
        published: status != DeviceStatus::Pending,
        issues,
        functions: vec![],
    };
    let (counts, issues) = summarize_devices([
        device(
            "a",
            DeviceStatus::Available,
            vec![Issue::Read("timeout".into())],
        ),
        device("b", DeviceStatus::Available, vec![]),
        device(
            "c",
            DeviceStatus::Pending,
            vec![Issue::Pending("description".into())],
        ),
        device(
            "d",
            DeviceStatus::Unavailable,
            vec![Issue::Unavailable("offline".into())],
        ),
        device(
            "e",
            DeviceStatus::Available,
            vec![Issue::Pending("new description".into())],
        ),
        device(
            "f",
            DeviceStatus::Unavailable,
            vec![Issue::Unavailable("offline".into())],
        ),
    ]);
    assert_eq!(
        counts,
        Counts {
            total: 6,
            available: 3,
            unavailable: 2,
            pending: 1,
            issues: 5,
            ..Counts::default()
        }
    );
    assert_eq!(
        issues
            .iter()
            .map(|issue| issue.did.as_str())
            .collect::<Vec<_>>(),
        ["d", "f", "c", "a", "e"]
    );
}

#[test]
fn overview_uses_the_visible_catalog_and_revokes_access_on_logout() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    fixtures::planned(
        &store,
        vec![SourceFixture::new(
            "member",
            "xiaomi.light.ceil04",
            serde_json::from_str(include_str!(
                "../../../../tests/fixtures/miot/xiaomi-ceil04-v1.json"
            ))
            .unwrap(),
        )],
    );
    let source = AppSource::new(&store, None);
    source.confirm_all();
    let app = Rc::new(App::open(source.handle.clone(), store));
    source.handle.pending(
        &fixtures::device_key("member"),
        &app.current().configuration,
        "planning failed".into(),
    );
    let management = Management::new(AuthReport::not_signed_in(1), directory.path().into(), 5540);
    management.prepare_devices();
    management.wait_for_home();
    assert_eq!(block_on(management.status()).phase, Phase::WaitingForHome);
    management.publish(app.clone());
    let status = block_on(management.status());
    assert_eq!(status.phase, Phase::InitialReads);
    assert_eq!(status.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(status.data_dir, directory.path());
    assert_eq!(status.configured_port, 5540);
    assert_eq!(status.listening_port, None);
    assert_eq!(
        status.counts.unwrap(),
        Catalog::new(&app).list(None, None, false).counts
    );
    assert_eq!(status.issues[0].did, "member");
    assert_eq!(
        status.configuration.unwrap().root_version,
        app.current().configuration.root_version
    );
    assert!(Rc::ptr_eq(&management.app().unwrap(), &app));
    management.wait_for_login();
    assert!(matches!(management.app(), Err(Phase::WaitingForLogin)));
    assert!(block_on(management.status()).counts.is_none());
}

#[test]
fn corrupt_credentials_require_logout_and_logout_waits_for_retirement() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    use crate::{
        storage::tests::XiaomiTestFixture, xiaomi::auth::tests::login_peer::previous_record,
    };
    let identity = store.load_identity().unwrap();
    store.matter().put(7, b"paired").unwrap();
    let mut record = previous_record();
    record.hub.as_mut().unwrap().private_key_pem = "invalid".into();
    store.xiaomi().fixture_replace(&record).unwrap();
    let peers = make_peers(&store, Failure::None);
    let management = Management::new(
        peers.auth.bridge_status().unwrap(),
        directory.path().into(),
        0,
    );
    assert_eq!(
        block_on(management.status()).phase,
        Phase::CorruptCredentials
    );
    block_on(async {
        for op in [AuthOperation::Login, AuthOperation::Check] {
            assert!(matches!(
                management
                    .authenticate(
                        &peers.auth,
                        op,
                        future::pending(),
                        async |_| panic!(),
                        || panic!(),
                        async || panic!()
                    )
                    .await,
                Err(AuthFailure::CorruptCredentials)
            ));
        }
        assert_eq!(peers.request_count(), 0);
        assert_eq!(store.xiaomi().load().unwrap(), Some(record));
        let (tx, rx) = async_channel::bounded(1);
        let mut logout = pin!(management.authenticate(
            &peers.auth,
            AuthOperation::Logout,
            future::ready(()),
            async |_| panic!(),
            || management.wait_for_login(),
            async || rx.recv().await.unwrap()
        ));
        assert!(future::poll_once(logout.as_mut()).await.is_none());
        assert_eq!(management.status().await.phase, Phase::WaitingForLogin);
        tx.send(()).await.unwrap();
        assert!(matches!(logout.await, Ok(AuthOutcome::LoggedOut)));
        assert!(store.xiaomi().load().unwrap().is_none());
        assert_eq!(store.load_identity().unwrap(), identity);
        assert_eq!(store.matter().get(7).unwrap().unwrap(), b"paired");
        let login = management
            .authenticate(
                &peers.auth,
                AuthOperation::Login,
                future::pending(),
                async |_| true,
                || management.prepare_devices(),
                async || panic!(),
            )
            .await;
        assert!(matches!(login, Ok(AuthOutcome::Report(_))));
    });
}

#[test]
fn disconnect_only_cancels_before_commit() {
    for committed in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let peers = make_peers(
            &store,
            if committed {
                Failure::CertificatePending
            } else {
                Failure::TokenPending
            },
        );
        let management = Management::new(
            peers.auth.bridge_status().unwrap(),
            directory.path().into(),
            0,
        );
        let changes = Cell::new(0);
        block_on(async {
            let (tx, rx) = async_channel::bounded(1);
            let mut login = pin!(management.authenticate(
                &peers.auth,
                AuthOperation::Login,
                async { rx.recv().await.unwrap() },
                async |challenge| {
                    assert!(challenge.url.contains("qr-secret"));
                    assert!(challenge.remaining_seconds > 0);
                    true
                },
                || changes.set(changes.get() + 1),
                async || panic!()
            ));
            let started = if committed {
                peers.certificate_started.clone()
            } else {
                peers.token_started.clone()
            };
            future::or(
                async { panic!("unexpected result {:?}", login.as_mut().await) },
                wait_for_test_signal(started),
            )
            .await;
            assert!(
                !serde_json::to_string(&management.status().await)
                    .unwrap()
                    .contains("secret")
            );
            assert!(matches!(
                management
                    .authenticate(
                        &peers.auth,
                        AuthOperation::Logout,
                        future::pending(),
                        async |_| panic!(),
                        || panic!(),
                        async || panic!()
                    )
                    .await,
                Err(AuthFailure::Busy(AuthOperation::Login))
            ));
            tx.send(()).await.unwrap();
            if committed {
                assert_eq!(changes.get(), 1);
                assert!(future::poll_once(login.as_mut()).await.is_none());
                peers.certificate_release.send(()).unwrap();
                let outcome = login.await.unwrap();
                assert!(
                    !serde_json::to_string(&outcome)
                        .unwrap()
                        .contains("access-new")
                );
                assert_eq!(changes.get(), 2);
            } else {
                assert!(matches!(login.await, Err(AuthFailure::Cancelled)));
                peers.token_release.send(()).unwrap();
                assert_eq!(changes.get(), 0);
            }
            assert_eq!(store.xiaomi().load().unwrap().is_some(), committed);
        });
    }
}

#[test]
fn check_repairs_a_failed_certificate_update_and_keeps_secrets_local() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let peers = make_peers(&store, Failure::Certificate);
    let management = Management::new(
        peers.auth.bridge_status().unwrap(),
        directory.path().into(),
        0,
    );
    block_on(async {
        let result = management
            .authenticate(
                &peers.auth,
                AuthOperation::Login,
                future::pending(),
                async |_| true,
                || {},
                async || panic!(),
            )
            .await;
        let Err(AuthFailure::Incomplete(report)) = result else {
            panic!("expected failed certificate maintenance")
        };
        assert!(matches!(report.maintenance, Maintenance::Failed(_)));
        assert_eq!(report.mijia, Session::Authenticated);
        let changed = Cell::new(false);
        let outcome = management
            .authenticate(
                &peers.auth,
                AuthOperation::Check,
                future::ready(()),
                async |_| panic!(),
                || changed.set(true),
                async || panic!(),
            )
            .await
            .unwrap();
        assert!(changed.get());
        let AuthOutcome::Report(report) = outcome else {
            panic!()
        };
        assert_eq!(report.maintenance, Maintenance::Updated);
        assert_eq!(report.certificate.as_ref().unwrap().status, Validity::Valid);
        assert_eq!(report.ha, Session::Authenticated);
        assert_eq!(report.account.as_ref().unwrap().uid, "uid");
        let wire = serde_json::to_string(&report).unwrap();
        for secret in [
            "service-new",
            "access-new",
            "refresh-new",
            "pass-new",
            "PRIVATE KEY",
            "qr-secret",
        ] {
            assert!(!wire.contains(secret));
        }
        assert_eq!(
            serde_json::from_str::<AccountStatus>(&wire).unwrap(),
            *report
        );
    });
}

#[test]
fn only_pairing_requests_receive_codes_from_the_running_instance() {
    use crate::matter::{Advertisement, Bridge};
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            block_on(async {
                let directory = tempfile::tempdir().unwrap();
                let store = Store::open(directory.path()).unwrap();
                let identity = store.load_identity().unwrap();
                let source = AppSource::new(&store, None);
                source.confirm_all();
                let app = Rc::new(App::open(source.handle.clone(), store.clone()));
                let management =
                    Management::new(AuthReport::not_signed_in(1), directory.path().into(), 0);
                management.update_adapter(app.diagnostics());
                management.publish(app.clone());
                assert!(matches!(
                    management.pairing(true).await,
                    Err(PairingFailure::Waiting(Phase::InitialReads))
                ));
                let bridge = Bridge::new(&store, &identity, app.clone());
                management.set_pairing(bridge.pairing_control());
                let mut advert = Advertisement::new(0);
                let mut runner = Box::pin(bridge.run_with_advertisement(
                    app.matter_configuration(),
                    &mut advert,
                    |_| Ok(()),
                ));
                assert!(future::poll_once(runner.as_mut()).await.is_none());
                future::or(
                    async {
                        let pairing = management.pairing(false).await.unwrap();
                        let repeated = management.pairing(true).await.unwrap();
                        assert_eq!(pairing.manual_code, repeated.manual_code);
                        let overview = management.status().await;
                        assert_eq!(overview.phase, Phase::Running);
                        assert!(overview.listening_port.unwrap() > 0);
                        assert!(matches!(
                            overview.pairing,
                            Some(Window::Basic {
                                remaining_seconds: 1..=900
                            })
                        ));
                        let wire = serde_json::to_string(&overview).unwrap();
                        assert!(!wire.contains(&pairing.manual_code.unwrap()));
                        assert!(!wire.contains(&pairing.qr_payload.unwrap()));
                        assert_eq!(serde_json::from_str::<Status>(&wire).unwrap(), overview);
                    },
                    async { panic!("runner stopped {:?}", runner.as_mut().await) },
                )
                .await;
                drop(runner);
                assert_eq!(management.status().await.listening_port, None);
                management.set_pairing(PairingControl::default());
                assert_eq!(management.status().await.phase, Phase::RebuildingMatter);
            })
        })
        .unwrap()
        .join()
        .unwrap();
}
