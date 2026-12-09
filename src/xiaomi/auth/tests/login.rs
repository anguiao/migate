use super::*;
use crate::storage::tests::database::open_database;
use crate::xiaomi::cloud::CloudErrorKind;
use diesel::connection::SimpleConnection;

#[test]
fn every_login_scans_and_exchanges_a_new_grant_even_when_credentials_exist() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let previous = previous_record();
    store.xiaomi().fixture_replace(&previous).unwrap();
    let peers = make_peers(&store, Failure::None);
    for _ in 0..2 {
        let attempt = block_on(peers.auth.begin_login()).unwrap();
        assert!(attempt.remaining().as_secs() <= 60);
        assert!(!format!("{attempt:?}").contains("secret"));
        let report = block_on(peers.auth.complete_login(attempt)).unwrap();
        assert!(report.is_success(), "{report:?}");
    }
    let saved = store.xiaomi().load().unwrap().unwrap();
    assert_eq!(saved.recovery.credentials.pass_token(), "pass-new");
    assert_eq!(saved.recovery.stop, None);
    assert!(!saved.ha.stopped);
    assert_eq!(saved.ha.client_uuid, UUID);
    assert_eq!(saved.hub, previous.hub);
    let account: Vec<_> = peers.account.try_iter().collect();
    assert_eq!(
        account
            .iter()
            .filter(|r| r.target.starts_with("/longPolling/loginUrl?"))
            .count(),
        2
    );
    assert_eq!(
        account
            .iter()
            .filter(|r| r.target.starts_with("/oauth2/userAuthorization"))
            .count(),
        2
    );
    assert_eq!(peers.mijia.try_iter().count(), 2);
    let ha: Vec<_> = peers.ha.try_iter().collect();
    assert_eq!(
        ha.iter().filter(|r| r.target.contains("get_token")).count(),
        2
    );
    assert_eq!(
        ha.iter().filter(|r| r.target.ends_with("gethome")).count(),
        2
    );
    assert!(ha.iter().all(|r| !r.target.ends_with("device_list_page")));
    for request in ha.iter().filter(|r| r.target.contains("get_token")) {
        assert!(request.target.contains("code-secret"));
        assert!(!request.target.contains("refresh_token"));
    }
}

#[test]
fn failed_candidate_at_each_stage_preserves_every_old_field_and_stop() {
    for failure in [
        Failure::Expired,
        Failure::WrongQrUid,
        Failure::Sts,
        Failure::Mijia,
        Failure::MijiaUid,
        Failure::Consent,
        Failure::ContextUid,
        Failure::Verification,
        Failure::Token,
        Failure::HomeUid,
        Failure::HomeMixedUid,
        Failure::HomeMissing,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let previous = previous_record();
        store.xiaomi().fixture_replace(&previous).unwrap();
        let peers = make_peers(&store, failure);
        let attempt = block_on(peers.auth.begin_login()).unwrap();
        let report = block_on(peers.auth.complete_login(attempt)).unwrap();
        assert!(!report.is_success());
        let failed = report.login_failure.as_ref().unwrap();
        let account = |stage, kind| matches!(&failed.reason, FailureReason::Account(error) if (error.stage(), error.kind()) == (stage, kind));
        let cloud =
            |kind| matches!(&failed.reason, FailureReason::Cloud(error) if error.kind() == &kind);
        let identity_mismatch = failed.reason == FailureReason::AccountIdentityMismatch;
        let (stage, expected_reason) = match failure {
            Failure::Expired => (
                "QR login and STS",
                account(AccountStage::QrPolling, AccountErrorKind::Timeout),
            ),
            Failure::WrongQrUid => (
                "QR login and STS",
                failed.reason == FailureReason::DifferentScannedAccount,
            ),
            Failure::Sts => (
                "QR login and STS",
                account(AccountStage::Sts, AccountErrorKind::Network),
            ),
            Failure::Mijia => (
                "Mijia session verification",
                cloud(CloudErrorKind::HttpStatus(503)),
            ),
            Failure::MijiaUid => ("Mijia session verification", identity_mismatch),
            Failure::Consent => (
                "HA OAuth authorization",
                account(AccountStage::HaAuthorization, AccountErrorKind::Rejected),
            ),
            Failure::ContextUid => ("HA OAuth authorization", identity_mismatch),
            Failure::Verification => (
                "HA OAuth authorization",
                account(
                    AccountStage::HaAuthorization,
                    AccountErrorKind::VerificationRequired,
                ),
            ),
            Failure::Token => (
                "HA OAuth token exchange",
                cloud(CloudErrorKind::HttpStatus(503)),
            ),
            Failure::HomeUid => ("HA OAuth account verification", identity_mismatch),
            Failure::HomeMixedUid => (
                "HA OAuth account verification",
                cloud(CloudErrorKind::Protocol),
            ),
            Failure::HomeMissing => (
                "HA OAuth account verification",
                failed.reason == FailureReason::CannotDetermineAccountIdentity,
            ),
            _ => unreachable!(),
        };
        assert_eq!(failed.stage, stage);
        assert!(expected_reason, "{failure:?}: {failed:?}");
        assert_eq!(store.xiaomi().load().unwrap(), Some(previous));
        for secret in [
            "pass-old",
            "pass-new",
            "service-old",
            "service-new",
            "qr-secret",
            "sts-secret",
            "verify-secret",
            "access-old",
            "access-new",
        ] {
            assert!(!format!("{report:?}").contains(secret));
        }
    }
}

#[test]
fn cancelling_a_pending_candidate_preserves_the_old_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let previous = previous_record();
    store.xiaomi().fixture_replace(&previous).unwrap();
    let peers = make_peers(&store, Failure::TokenPending);
    let attempt = block_on(peers.auth.begin_login()).unwrap();
    block_on(future::or(
        async {
            let _ = peers.auth.complete_login(attempt).await;
        },
        wait_for_test_signal(peers.token_started.clone()),
    ));
    peers.token_release.send(()).unwrap();
    peers
        .token_finished
        .recv_timeout(Duration::from_secs(2))
        .unwrap();
    assert_eq!(peers.ha.try_iter().count(), 1);
    assert_eq!(store.xiaomi().load().unwrap(), Some(previous));
}

#[test]
fn commit_failure_rolls_back_all_candidate_credentials_and_stop_flags() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let previous = previous_record();
    store.xiaomi().fixture_replace(&previous).unwrap();
    open_database(store.path()).batch_execute("CREATE TRIGGER fail_login BEFORE INSERT ON xiaomi_mijia_session BEGIN SELECT RAISE(ABORT, 'test failure'); END;").unwrap();
    let peers = make_peers(&store, Failure::None);
    let attempt = block_on(peers.auth.begin_login()).unwrap();
    assert!(matches!(
        block_on(peers.auth.complete_login(attempt)),
        Err(AuthError::LoginStep {
            stage: "credential commit",
            ..
        })
    ));
    assert_eq!(store.xiaomi().load().unwrap(), Some(previous));
}

#[test]
fn failed_certificate_keeps_committed_credentials_and_hub_and_check_retries() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let peers = make_peers(&store, Failure::Certificate);
    let attempt = block_on(peers.auth.begin_login()).unwrap();
    let report = block_on(peers.auth.complete_login(attempt)).unwrap();
    assert!(matches!(
        report.certificate_update,
        CertificateUpdate::Failed(FailureReason::Cloud(_))
    ));
    let saved = store.xiaomi().load().unwrap().unwrap();
    assert_eq!(saved.recovery.credentials.pass_token(), "pass-new");
    assert!(saved.hub.as_ref().unwrap().certificate_pem.is_none());
    let report = block_on(peers.auth.check()).unwrap();
    assert!(report.is_success(), "{report:?}");
    let updated = store.xiaomi().load().unwrap().unwrap();
    assert_eq!(
        saved.hub.as_ref().unwrap().private_key_pem,
        updated.hub.as_ref().unwrap().private_key_pem
    );
    assert!(updated.hub.unwrap().certificate_pem.is_some());
    assert_eq!(
        peers
            .account
            .try_iter()
            .filter(|r| r.target.starts_with("/longPolling/loginUrl?"))
            .count(),
        1
    );
}
