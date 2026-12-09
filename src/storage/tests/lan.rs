use super::XiaomiTestFixture;
use crate::storage::tests::database::open_database;
use diesel::connection::SimpleConnection;

#[test]
fn confirmed_records_are_scoped_and_survive_reopen() {
    use crate::xiaomi::lan::Token;
    use crate::{configuration::Scope, storage::Store};
    let dir = tempfile::tempdir().unwrap();
    let scope = Scope {
        uid: "owner".into(),
        home_id: "home".into(),
    };
    let other = Scope {
        uid: "owner".into(),
        home_id: "other".into(),
    };
    let record = crate::storage::LanRecord {
        scope: scope.clone(),
        did: "656878122".into(),
        model: "dmaker.fan.p5c".into(),
        address: "192.0.2.5".parse().unwrap(),
        token: Token::from_bytes([
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ]),
    };
    let store = Store::open(dir.path()).unwrap();
    store.lan().save(&record).unwrap();
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(
        store.lan().load(&scope, &record.did).unwrap(),
        Some(record.clone())
    );
    assert_eq!(store.lan().load(&other, &record.did).unwrap(), None);
    store.lan().remove(&record.did).unwrap();
    assert_eq!(store.lan().load(&scope, &record.did).unwrap(), None);
}

#[test]
fn same_account_login_preserves_lan_and_logout_erases_it() {
    use crate::{configuration::Scope, storage::Store, xiaomi::lan::Token};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let old = super::xiaomi_credentials("owner");
    store.xiaomi().fixture_replace(&old).unwrap();
    let scope = Scope {
        uid: "owner".into(),
        home_id: "home".into(),
    };
    let record = crate::storage::LanRecord {
        scope: scope.clone(),
        did: "656878122".into(),
        model: "dmaker.fan.p5c".into(),
        address: "192.0.2.5".parse().unwrap(),
        token: Token::from_bytes([
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ]),
    };
    store.lan().save(&record).unwrap();
    let second_record = crate::storage::LanRecord {
        scope: Scope {
            home_id: "second".into(),
            ..scope.clone()
        },
        did: "another".into(),
        ..record.clone()
    };
    store.lan().save(&second_record).unwrap();
    let mut updated = old.ha.authorization.clone();
    updated.tokens.access_token = "replacement".into();
    let mut db = open_database(store.path());
    db.batch_execute("CREATE TRIGGER reject_auth BEFORE UPDATE ON xiaomi_ha_oauth BEGIN SELECT RAISE(ABORT, 'rejected'); END;").unwrap();
    assert!(
        store
            .xiaomi()
            .commit_login(
                &old.recovery.credentials,
                &old.mijia,
                &old.ha.client_uuid,
                &updated
            )
            .is_err()
    );
    assert_eq!(
        store.lan().load(&scope, &record.did).unwrap(),
        Some(record.clone())
    );
    assert_eq!(store.xiaomi().load().unwrap(), Some(old.clone()));
    db.batch_execute("DROP TRIGGER reject_auth;").unwrap();
    store
        .xiaomi()
        .commit_login(
            &old.recovery.credentials,
            &old.mijia,
            &old.ha.client_uuid,
            &updated,
        )
        .unwrap();
    assert_eq!(
        store.lan().load(&scope, &record.did).unwrap(),
        Some(record.clone())
    );
    assert_eq!(
        store.xiaomi().load().unwrap().unwrap().ha.authorization,
        updated
    );
    store.xiaomi().logout().unwrap();
    assert!(
        store
            .lan()
            .load(&second_record.scope, &second_record.did)
            .unwrap()
            .is_none()
    );
    assert_eq!(store.lan().load(&scope, &record.did).unwrap(), None);
}
