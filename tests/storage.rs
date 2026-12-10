#[path = "support/database.rs"]
mod database;

use database::open_database;
use diesel::{
    connection::SimpleConnection,
    prelude::*,
    sql_query,
    sql_types::{BigInt, Binary, Text},
};
use migate::{config::Config, storage::Store};
use std::{error::Error as _, fs};

#[derive(QueryableByName)]
struct Count {
    #[diesel(sql_type = BigInt)]
    count: i64,
}

#[test]
fn initializes_and_restores_independent_identities() {
    #[derive(QueryableByName)]
    struct Version {
        #[diesel(sql_type = BigInt)]
        user_version: i64,
    }

    #[derive(QueryableByName)]
    struct Column {
        #[diesel(sql_type = Text)]
        name: String,
    }

    #[derive(QueryableByName)]
    struct Metadata {
        #[diesel(sql_type = BigInt)]
        root_version: i64,
        #[diesel(sql_type = BigInt)]
        max_endpoint: i64,
        #[diesel(sql_type = BigInt)]
        waiting_for_home: i64,
        #[diesel(sql_type = diesel::sql_types::Nullable<Text>)]
        uid: Option<String>,
        #[diesel(sql_type = diesel::sql_types::Nullable<Text>)]
        home_id: Option<String>,
    }

    let root = tempfile::tempdir().unwrap();
    let empty = root.path().join("empty%3F?cache=private#fragment");
    for dir in [root.path().join("new"), empty.clone()] {
        if dir == empty {
            fs::create_dir(&dir).unwrap();
        }
        let store = Store::open(&dir).unwrap();
        let mut db = open_database(store.path());
        assert_eq!(
            sql_query("PRAGMA user_version")
                .get_result::<Version>(&mut db)
                .unwrap()
                .user_version,
            15
        );
        let topology_tables = sql_query(
            "SELECT name FROM sqlite_schema WHERE type = 'table'
             AND name NOT GLOB 'sqlite_*' AND name NOT GLOB 'xiaomi_*'
             AND name NOT IN ('identity', 'blobs') ORDER BY name",
        )
        .load::<Column>(&mut db)
        .unwrap()
        .into_iter()
        .map(|row| row.name)
        .collect::<Vec<_>>();
        assert_eq!(topology_tables, ["device_admission", "home_configuration"]);
        let identity = store.load_identity().unwrap();
        assert_eq!(identity.bridge_id.len(), 32);
        let metadata = sql_query(
            "SELECT root_version, max_endpoint, waiting_for_home, uid, home_id
             FROM home_configuration WHERE id = 1",
        )
        .get_result::<Metadata>(&mut db)
        .unwrap();
        assert_eq!(metadata.root_version, 1);
        assert_eq!(metadata.max_endpoint, 1);
        assert_eq!(metadata.waiting_for_home, 0);
        assert_eq!(metadata.uid, None);
        assert_eq!(metadata.home_id, None);
        let columns = sql_query("SELECT name FROM pragma_table_info('identity') ORDER BY cid")
            .load::<Column>(&mut db)
            .unwrap()
            .into_iter()
            .map(|column| column.name)
            .collect::<Vec<_>>();
        assert_eq!(columns, ["id", "bridge_id"]);
        drop(store);
        assert_eq!(
            Store::open(&dir).unwrap().load_identity().unwrap(),
            identity
        );
    }
    assert_ne!(
        Store::open(root.path().join("new"))
            .unwrap()
            .load_identity()
            .unwrap(),
        Store::open(empty).unwrap().load_identity().unwrap()
    );
}

#[test]
fn raw_blobs_are_durable_on_each_mutation() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let matter = store.matter();
    let observer = Store::open(dir.path()).unwrap().matter();
    let blob = [0, 255, 42, 128];
    matter.put(7, &blob).unwrap();
    assert!(observer.contains(7).unwrap());
    assert_eq!(observer.get(7).unwrap().as_deref(), Some(blob.as_slice()));
    matter.put(7, b"updated").unwrap();
    assert_eq!(
        observer.get(7).unwrap().as_deref(),
        Some(b"updated".as_slice())
    );
    matter.put(u16::MAX, &[]).unwrap();
    assert!(observer.contains(u16::MAX).unwrap());
    assert_eq!(observer.get(u16::MAX).unwrap(), Some(vec![]));
    assert!(!matter.contains(8).unwrap());
    assert_eq!(matter.get(8).unwrap(), None);
    matter.delete(8).unwrap();
    matter.delete(7).unwrap();
    assert!(!observer.contains(7).unwrap());
    assert_eq!(observer.get(7).unwrap(), None);
    let reopened = Store::open(dir.path()).unwrap();
    assert_eq!(reopened.matter().get(7).unwrap(), None);
    assert_eq!(reopened.matter().get(u16::MAX).unwrap(), Some(vec![]));
    assert_eq!(
        reopened.load_identity().unwrap(),
        store.load_identity().unwrap()
    );
}

#[test]
fn matter_handles_share_data_and_outlive_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let other = store.clone();
    let first = store.matter();
    drop(store);
    let second = other.matter();
    drop(other);

    first.put(7, b"first").unwrap();
    assert_eq!(second.get(7).unwrap().as_deref(), Some(b"first".as_slice()));
    let clone = second.clone();
    drop(second);
    clone.put(7, b"updated").unwrap();
    assert_eq!(
        first.get(7).unwrap().as_deref(),
        Some(b"updated".as_slice())
    );
}

#[test]
fn corruption_and_partial_initialization_are_preserved() {
    for contents in [b"SECRET CONTENT".as_slice(), b""] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        fs::write(&path, contents).unwrap();
        let error = Store::open(dir.path()).err().unwrap();
        assert_eq!(error.operation(), "validate database schema");
        assert!(error.to_string().contains(path.to_str().unwrap()));
        assert!(!format!("{error:?} {error}").contains("SECRET CONTENT"));
        assert_eq!(fs::read(path).unwrap(), contents);
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("leftover"), b"secret").unwrap();
    let error = Store::open(dir.path()).err().unwrap();
    assert_eq!(error.operation(), "initialize data directory");
    assert!(error.to_string().contains("initialization is incomplete"));
    assert!(!dir.path().join("state.db").exists());
    assert_eq!(fs::read(dir.path().join("leftover")).unwrap(), b"secret");
}

#[test]
fn missing_identity_is_not_regenerated() {
    #[derive(QueryableByName)]
    struct Blob {
        #[diesel(sql_type = Binary)]
        value: Vec<u8>,
    }

    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path())
        .unwrap()
        .matter()
        .put(7, b"secret")
        .unwrap();
    let mut db = open_database(dir.path().join("state.db"));
    db.batch_execute("DELETE FROM identity").unwrap();
    assert!(Store::open(dir.path()).unwrap().load_identity().is_err());
    assert_eq!(
        sql_query("SELECT count(*) AS count FROM identity")
            .get_result::<Count>(&mut db)
            .unwrap()
            .count,
        0
    );
    assert_eq!(
        sql_query("SELECT value FROM blobs WHERE key = 7")
            .get_result::<Blob>(&mut db)
            .unwrap()
            .value,
        b"secret"
    );
}

#[test]
fn failed_mutations_preserve_data_without_exposing_contents() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap().matter();
    store.put(1, b"original").unwrap();
    let path = dir.path().join("state.db");
    let mut db = open_database(&path);
    db.batch_execute(
        "CREATE TRIGGER reject_update AFTER UPDATE ON blobs BEGIN
            SELECT RAISE(ABORT, 'SECRET CONTENT');
        END;
        CREATE TRIGGER reject_delete AFTER DELETE ON blobs BEGIN
            SELECT RAISE(ABORT, 'SECRET CONTENT');
        END;",
    )
    .unwrap();
    for (result, operation) in [
        (
            store.put(1, b"SECRET CONTENT"),
            "write Matter data for key 1",
        ),
        (store.delete(1), "delete Matter data for key 1"),
    ] {
        let error = result.unwrap_err();
        assert_eq!(error.path(), path);
        assert_eq!(error.operation(), operation);
        let source = error.source().unwrap();
        assert_eq!(source.to_string(), "SQLite statement failed");
        assert!(source.source().is_none());
        assert!(!format!("{error:?} {error}").contains("SECRET CONTENT"));
        assert_eq!(
            store.get(1).unwrap().as_deref(),
            Some(b"original".as_slice())
        );
    }
    assert_eq!(
        Store::open(dir.path())
            .unwrap()
            .matter()
            .get(1)
            .unwrap()
            .as_deref(),
        Some(b"original".as_slice())
    );
}

#[test]
fn uses_final_config_directory_and_reports_io_failure() {
    let root = tempfile::tempdir().unwrap();
    let config = Config::parse(
        ["--data-dir".into(), "selected".into()],
        Some("ignored".into()),
        None,
        Some("unused".into()),
        root.path(),
    )
    .unwrap();
    Store::open(&config.data_dir).unwrap();
    assert!(config.data_dir.join("state.db").is_file());
    assert!(!root.path().join("ignored").exists());
    let path = root.path().join("file");
    fs::write(&path, b"secret").unwrap();
    let error = Store::open(&path).err().unwrap();
    assert_eq!(error.path(), path);
    assert_eq!(error.operation(), "create data directory");
    assert!(error.source().unwrap().is::<std::io::Error>());
    assert_eq!(fs::read(path).unwrap(), b"secret");
}

#[test]
fn old_schemas_are_rejected_without_modifying_data_or_permissions() {
    for version in [13, 14] {
        assert_unsupported_schema_is_untouched(version);
    }
}

fn assert_unsupported_schema_is_untouched(version: u8) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("data");
    fs::create_dir(&dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = dir.join("state.db");
    let mut db = open_database(&path);
    db.batch_execute(&format!("PRAGMA user_version = {version}"))
        .unwrap();
    db.batch_execute(
        "CREATE TABLE bridge_configuration (id INTEGER PRIMARY KEY, json TEXT NOT NULL) STRICT;
         INSERT INTO bridge_configuration VALUES (1, '{\"saved\":true}');",
    )
    .unwrap();
    drop(db);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let before = directory_snapshot(&dir);

    let error = Store::open(&dir).err().unwrap();
    assert_eq!(error.path(), path);
    assert_eq!(error.operation(), "validate database schema");
    assert!(
        error
            .to_string()
            .contains("Database version is not supported")
    );
    // A rejected database must be left byte-for-byte and permission-for-
    // permission untouched: no journal, no chmod, no schema rewrite.
    assert!(directory_snapshot(&dir) == before);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }
    for existing_lock in [false, true] {
        if existing_lock {
            fs::write(dir.join("instance.lock"), b"old lock").unwrap();
        }
        let before = directory_snapshot(&dir);
        for arguments in [&[][..], &["auth", "logout"][..]] {
            let output = std::process::Command::new(env!("CARGO_BIN_EXE_migate"))
                .arg("--data-dir")
                .arg(&dir)
                .args(arguments)
                .output()
                .unwrap();
            assert!(!output.status.success());
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("Choose a new data directory")
            );
            assert!(directory_snapshot(&dir) == before);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                    0o755
                );
                assert_eq!(
                    fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                    0o644
                );
            }
        }
    }
}

fn directory_snapshot(dir: &std::path::Path) -> Vec<(std::ffi::OsString, Vec<u8>)> {
    let mut entries = fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), fs::read(entry.path()).unwrap())
        })
        .collect::<Vec<_>>();
    entries.sort();
    entries
}

#[test]
fn invalid_current_schema_reports_sql_errors_without_replacing_identity() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let identity = store.load_identity().unwrap();
    let mut db = open_database(store.path());
    drop(store);
    db.batch_execute("ALTER TABLE blobs DROP COLUMN value;")
        .unwrap();

    let reopened = Store::open(dir.path()).unwrap();
    let error = reopened.matter().get(7).unwrap_err();
    assert_eq!(error.operation(), "read Matter data for key 7");
    assert_eq!(
        error.source().unwrap().to_string(),
        "SQLite statement failed"
    );
    assert_eq!(reopened.load_identity().unwrap(), identity);
}

#[cfg(unix)]
#[test]
fn opening_storage_tightens_directory_and_database_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("private");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    let store = Store::open(&dir).unwrap();
    assert_eq!(store.path(), dir.join("state.db"));
    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(dir.join("state.db"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}
