use crate::storage::Store;
use diesel::{
    connection::SimpleConnection,
    prelude::*,
    sql_query,
    sql_types::{Integer, Text},
};
use std::error::Error as _;

#[test]
fn shared_connection_enforces_foreign_keys_with_safe_errors() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let matter = store.clone().matter();

    store
        .connection()
        .batch_execute(
            "CREATE TEMP TABLE parent (id INTEGER PRIMARY KEY) STRICT;
         CREATE TEMP TABLE child (parent_id INTEGER NOT NULL REFERENCES parent(id)) STRICT;
         CREATE TEMP TRIGGER check_parent BEFORE INSERT ON main.blobs BEGIN
             INSERT INTO child (parent_id) VALUES (NEW.key);
         END;",
        )
        .unwrap();

    let error = matter.put(7, b"private bytes").unwrap_err();
    assert_eq!(error.path(), store.path());
    assert_eq!(error.operation(), "write Matter data for key 7");
    let source = error.source().unwrap();
    assert_eq!(source.to_string(), "SQLite foreign key constraint failed");
    assert!(source.source().is_none());
    assert_eq!(matter.get(7).unwrap(), None);

    store
        .connection()
        .batch_execute("INSERT INTO parent (id) VALUES (7)")
        .unwrap();
    matter.put(7, b"private bytes").unwrap();
    assert_eq!(matter.get(7).unwrap().unwrap(), b"private bytes");
}

#[test]
fn durability_settings_apply_on_creation_and_reopen() {
    #[derive(QueryableByName)]
    struct Settings {
        #[diesel(sql_type = Text)]
        journal_mode: String,
        #[diesel(sql_type = Integer)]
        synchronous: i32,
    }

    let dir = tempfile::tempdir().unwrap();
    for _ in 0..2 {
        let store = Store::open(dir.path()).unwrap();
        let settings = sql_query(
            "SELECT journal_mode, synchronous FROM pragma_journal_mode(), pragma_synchronous()",
        )
        .get_result::<Settings>(&mut *store.connection())
        .unwrap();
        assert_eq!(settings.journal_mode, "delete");
        assert_eq!(settings.synchronous, 3);
    }
}
