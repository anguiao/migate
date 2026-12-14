use super::*;
use crate::storage::tests::database::open_database;
use diesel::connection::SimpleConnection;

#[test]
fn local_status_distinguishes_missing_invalid_and_repaired_certificates() {
    let mismatch = valid_record("other-uid", "access", NOW + 500, NOW + 1_000_000)
        .hub
        .unwrap()
        .certificate_pem;
    for (certificate, expected) in [
        (None, FailureReason::MissingCertificate),
        (
            Some("malformed certificate".to_owned()),
            FailureReason::InvalidCertificate,
        ),
        (mismatch, FailureReason::InvalidCertificate),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut record = valid_record("uid", "access", NOW + 500, NOW + 1_000_000);
        let original = record.hub.as_ref().unwrap().certificate_pem.clone();
        record.hub.as_mut().unwrap().certificate_pem = certificate;
        store.xiaomi().fixture_replace(&record).unwrap();
        let (auth, requests) = service(&store, vec![]);
        let report = auth.local_status().unwrap();
        assert_eq!(report.account.as_ref().unwrap().uid, "uid");
        assert!(matches!(report.ha, AuthenticationState::Checking));
        assert_eq!(report.certificate, None);
        assert_eq!(
            report.certificate_update,
            CertificateUpdate::Failed(expected)
        );
        record.hub.as_mut().unwrap().certificate_pem = original;
        store.xiaomi().fixture_replace(&record).unwrap();
        let repaired = auth.local_status().unwrap();
        assert!(repaired.certificate.is_some());
        assert_eq!(repaired.certificate_update, CertificateUpdate::NotNeeded);
        assert!(requests.try_recv().is_err());
    }
}

#[test]
fn corrupt_credentials_block_login_and_check_but_logout_does_not_load() {
    for corruption in [
        "UPDATE xiaomi_ha_oauth SET redirect_uri = 'http://evil.invalid/api/webhook/x'",
        "UPDATE xiaomi_ha_oauth SET redirect_uri = 'http://user@homeassistant.local:8123/api/webhook/0123456789abcdef0123456789abcdef'",
        "UPDATE xiaomi_ha_oauth SET redirect_uri = 'http://homeassistant.local:8123/api/webhook/0123456789abcdef0123456789abcdef?query=x'",
        "UPDATE xiaomi_ha_oauth SET redirect_uri = 'http://homeassistant.local:8123/api/webhook/0123456789abcdef0123456789abcdef#fragment'",
        "UPDATE xiaomi_hub SET private_key_pem = 'not a key'",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let record = valid_record("uid", "access", NOW + 500, NOW + 1_000_000);
        store.xiaomi().fixture_replace(&record).unwrap();
        open_database(store.path())
            .batch_execute(corruption)
            .unwrap();
        let (auth, requests) = service(&store, vec![]);
        assert!(matches!(
            block_on(auth.begin_login()),
            Err(AuthError::Storage(_))
        ));
        assert!(matches!(block_on(auth.check()), Err(AuthError::Storage(_))));
        assert!(matches!(auth.local_status(), Err(AuthError::Storage(_))));
        assert!(matches!(
            auth.bridge_status(),
            Ok(BridgeAuth::CorruptCredentials)
        ));
        assert!(requests.try_recv().is_err());
        auth.logout().unwrap();
        assert!(store.xiaomi().load().unwrap().is_none());
    }
}

#[test]
fn certificate_binding_failures_do_not_remove_the_account() {
    for corruption in [
        "UPDATE xiaomi_hub SET certificate_pem = 'not a certificate'",
        "UPDATE xiaomi_hub SET virtual_did = '1'",
        "UPDATE xiaomi_account SET uid = 'other-account'; UPDATE xiaomi_account_recovery SET user_id = 'other-account'; UPDATE xiaomi_mijia_session SET user_id = 'other-account'",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let record = valid_record("uid", "access", NOW + 500, NOW + 1_000_000);
        store.xiaomi().fixture_replace(&record).unwrap();
        open_database(store.path())
            .batch_execute(corruption)
            .unwrap();
        let (auth, _) = service(&store, vec![]);
        let report = auth.local_status().unwrap();
        assert_eq!(report.certificate, None);
        let saved = store.xiaomi().load().unwrap().unwrap();
        assert_eq!(report.account.as_ref().unwrap().uid, saved.uid);
        assert_eq!(
            report.certificate_update,
            CertificateUpdate::Failed(FailureReason::InvalidCertificate)
        );
        assert!(matches!(report.ha, AuthenticationState::Checking));
        store.xiaomi().logout().unwrap();
        assert!(store.xiaomi().load().unwrap().is_none());
    }
}

#[test]
fn dropping_pending_check_keeps_prior_refresh_and_certificate() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let old = valid_record("uid", "old", NOW, NOW + 1_000_000);
    let old_certificate = old.hub.as_ref().unwrap().certificate_pem.clone();
    store.xiaomi().fixture_replace(&old).unwrap();
    let check_pending = Arc::new(AtomicBool::new(false));
    let check_signal = check_pending.clone();
    let (release, gate) = flume::bounded(1);
    let (finished, completion) = flume::bounded(1);
    let (base, requests) = dynamic_mock_server(2, move |request| {
        if request.target.contains("get_token") {
            MockResponse::json(200, &token_body("fresh", "rotated"))
        } else {
            check_signal.store(true, Ordering::SeqCst);
            let finished = finished.clone();
            MockResponse::json(200, &home_body(Some("uid"), &["did"]))
                .gated(gate.clone())
                .on_sent(move || finished.send(()).unwrap())
        }
    });
    let auth = AuthService::with_clock(
        store.xiaomi(),
        CloudClient::for_test(&base, Duration::from_secs(1)).unwrap(),
        now,
    );
    block_on(future::or(
        async {
            let _ = auth.check().await;
        },
        wait_for_test_signal(check_pending),
    ));
    release.send(()).unwrap();
    completion.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(requests.try_iter().count(), 2);
    let saved = store.xiaomi().load().unwrap().unwrap();
    assert_eq!(saved.ha.authorization.tokens.access_token, "fresh");
    assert_eq!(saved.ha.authorization.tokens.refresh_token, "rotated");
    assert_eq!(saved.hub.as_ref().unwrap().certificate_pem, old_certificate);
}

#[test]
fn bridge_status_propagates_database_read_failure() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    open_database(store.path())
        .batch_execute("DROP TABLE xiaomi_hub")
        .unwrap();
    let (auth, _) = service(&store, vec![]);
    assert!(matches!(auth.bridge_status(), Err(AuthError::Storage(_))));
}
