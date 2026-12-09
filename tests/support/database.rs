use diesel::{prelude::*, sqlite::SqliteConnection};
use std::path::Path;

pub fn open_database(path: impl AsRef<Path>) -> SqliteConnection {
    SqliteConnection::establish(path.as_ref().to_str().unwrap()).unwrap()
}
