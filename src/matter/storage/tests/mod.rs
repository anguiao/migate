use super::*;
use crate::storage::Store;
use crate::storage::tests::database::open_database;
use diesel::connection::SimpleConnection;
use std::error::Error as _;

#[test]
fn raw_blob_roundtrip_and_removal() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let mut kv = StoreAdapter::new(store.matter());
    kv.store(123, &[1, 2, 3], &mut []).unwrap();
    let mut restored = StoreAdapter::new(Store::open(dir.path()).unwrap().matter());
    let mut buf = [0; 10];
    assert_eq!(
        restored.load(123, &mut buf[..2]).unwrap_err().code(),
        ErrorCode::NoSpace
    );
    restored.check_failure().unwrap();
    assert_eq!(restored.load(123, &mut buf).unwrap(), Some(&[1, 2, 3][..]));
    restored.remove(123, &mut []).unwrap();
    assert_eq!(restored.load(123, &mut buf).unwrap(), None);
    assert!(!store.matter().contains(123).unwrap());
}

#[test]
fn discarding_subscriptions_preserves_other_protocol_records() {
    use rs_matter::persist::{BASIC_INFO_KEY, BINDINGS_KEY, EVENT_EPOCH_KEY, FABRIC_KEYS_START};
    let dir = tempfile::tempdir().unwrap();
    let database = Store::open(dir.path()).unwrap();
    let store = database.matter();
    let retained = [
        FABRIC_KEYS_START + 1,
        BASIC_INFO_KEY,
        EVENT_EPOCH_KEY,
        BINDINGS_KEY,
    ];
    for key in retained {
        store.put(key, &[1, 2, 3]).unwrap();
    }
    for slot in 0..DEFAULT_MAX_SUBSCRIPTIONS {
        store
            .put(PERSISTENT_SUBSCRIPTIONS_START + slot as u16, &[4, 5, 6])
            .unwrap();
    }
    let configuration = database.devices().load_configuration().unwrap();
    database
        .devices()
        .commit_configuration(
            &configuration,
            &configuration,
            &Default::default(),
            &[],
            Some(subscription_keys()),
        )
        .unwrap();
    for slot in 0..DEFAULT_MAX_SUBSCRIPTIONS {
        assert!(
            !store
                .contains(PERSISTENT_SUBSCRIPTIONS_START + slot as u16)
                .unwrap()
        );
    }
    for key in retained {
        assert_eq!(store.get(key).unwrap(), Some(vec![1, 2, 3]));
    }
}

#[test]
fn database_failures_reach_fatal_watcher() {
    for (operation, context) in [
        ("load", "read Matter data for key 1"),
        ("store", "write Matter data for key 1"),
        ("remove", "delete Matter data for key 1"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut kv = StoreAdapter::new(Store::open(dir.path()).unwrap().matter());
        let mut db = open_database(dir.path().join("state.db"));
        db.batch_execute("ALTER TABLE blobs RENAME TO unavailable_blobs")
            .unwrap();
        let result = match operation {
            "load" => kv.load(1, &mut [0; 10]).map(|_| ()),
            "store" => kv.store(1, &[1], &mut []),
            _ => kv.remove(1, &mut []),
        };
        assert_eq!(
            result.unwrap_err().code(),
            ErrorCode::StdIoError,
            "{operation}"
        );
        let error =
            futures_lite::future::block_on(futures_lite::future::poll_once(kv.wait_failure()))
                .expect("storage failure must be recorded");
        assert_eq!(error.path(), dir.path().join("state.db"));
        assert_eq!(error.operation(), context);
        let source = error.source().unwrap();
        assert_eq!(source.to_string(), "SQLite statement failed");
        assert!(source.source().is_none());
        let startup_error = kv.with_context("restore Matter data", Ok(())).unwrap_err();
        assert_eq!(startup_error.operation(), context);
    }
}

#[test]
fn observed_failure_remains_sticky_and_stops_future_writes() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = StoreAdapter::new(Store::open(dir.path()).unwrap().matter());
    store.store(1, &[1], &mut []).unwrap();
    let mut db = open_database(dir.path().join("state.db"));
    db.batch_execute("ALTER TABLE blobs RENAME TO unavailable_blobs")
        .unwrap();
    assert!(store.store(1, &[2], &mut []).is_err());
    db.batch_execute("ALTER TABLE unavailable_blobs RENAME TO blobs")
        .unwrap();
    let error = store.check_failure().unwrap_err();
    assert_eq!(error.operation(), "write Matter data for key 1");
    assert!(store.store(2, &[2], &mut []).is_err());
    assert!(store.remove(1, &mut []).is_err());
    assert!(store.load(1, &mut [0; 10]).is_err());
    let reopened = Store::open(dir.path()).unwrap().matter();
    assert_eq!(reopened.get(1).unwrap(), Some(vec![1]));
    assert_eq!(reopened.get(2).unwrap(), None);
}
