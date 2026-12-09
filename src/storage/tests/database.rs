use super::super::schema::device_admission;
use diesel::{prelude::*, sqlite::SqliteConnection};
use serde_json::Value;
use std::path::Path;

pub(crate) fn open_database(path: impl AsRef<Path>) -> SqliteConnection {
    SqliteConnection::establish(path.as_ref().to_str().unwrap()).unwrap()
}

pub(super) fn native_text(db: &mut SqliteConnection, did: &str) -> String {
    device_admission::table
        .find(("xiaomi", did))
        .select(device_admission::native_json)
        .first::<Option<String>>(db)
        .unwrap()
        .unwrap()
}

pub(crate) fn native_json(db: &mut SqliteConnection, did: &str) -> Value {
    serde_json::from_str(&native_text(db, did)).unwrap()
}

pub(super) fn overwrite_native_json(db: &mut SqliteConnection, did: &str, value: &Value) {
    diesel::update(device_admission::table.find(("xiaomi", did)))
        .set(device_admission::native_json.eq(value.to_string()))
        .execute(db)
        .unwrap();
}
