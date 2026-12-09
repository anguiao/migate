use super::super::schema::bridge_configuration;
use diesel::{prelude::*, sqlite::SqliteConnection};
use std::path::Path;

pub(crate) fn open_database(path: impl AsRef<Path>) -> SqliteConnection {
    SqliteConnection::establish(path.as_ref().to_str().unwrap()).unwrap()
}

pub(crate) fn configuration_json(db: &mut SqliteConnection) -> String {
    bridge_configuration::table
        .find(1)
        .select(bridge_configuration::json)
        .first(db)
        .unwrap()
}

pub(super) fn overwrite_configuration_json(db: &mut SqliteConnection, json: String) {
    diesel::update(bridge_configuration::table.find(1))
        .set(bridge_configuration::json.eq(json))
        .execute(db)
        .unwrap();
}
