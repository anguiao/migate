use super::{StorageError, Store, row::Blob};
use diesel::{
    prelude::*,
    result::QueryResult,
    sql_query,
    sql_types::{Binary, Bool, Integer},
    sqlite::SqliteConnection,
};
use std::{ops::Range, path::Path};

/// Raw Matter records. Their encoding and key allocation belong to the protocol stack.
#[derive(Clone)]
pub struct MatterStore {
    store: Store,
}

impl MatterStore {
    pub(super) fn new(store: Store) -> Self {
        Self { store }
    }

    pub fn path(&self) -> &Path {
        self.store.path()
    }

    pub fn get(&self, key: u16) -> Result<Option<Vec<u8>>, StorageError> {
        #[derive(QueryableByName)]
        struct Record {
            #[diesel(sql_type = Binary)]
            value: Blob,
        }

        sql_query("SELECT value FROM blobs WHERE key = ?")
            .bind::<Integer, _>(i32::from(key))
            .get_result::<Record>(&mut *self.store.connection())
            .optional()
            .map(|record| record.map(|record| record.value.0))
            .map_err(|e| {
                self.store
                    .database_error(format!("read Matter data for key {key}"), e)
            })
    }

    pub fn contains(&self, key: u16) -> Result<bool, StorageError> {
        #[derive(QueryableByName)]
        struct Presence {
            #[diesel(sql_type = Bool)]
            present: bool,
        }

        sql_query("SELECT EXISTS(SELECT 1 FROM blobs WHERE key = ?) AS present")
            .bind::<Integer, _>(i32::from(key))
            .get_result::<Presence>(&mut *self.store.connection())
            .map(|presence| presence.present)
            .map_err(|e| {
                self.store
                    .database_error(format!("check Matter data for key {key}"), e)
            })
    }

    pub fn put(&self, key: u16, value: &[u8]) -> Result<(), StorageError> {
        sql_query(
            "INSERT INTO blobs (key, value) VALUES (?, ?)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        )
        .bind::<Integer, _>(i32::from(key))
        .bind::<Binary, _>(value)
        .execute(&mut *self.store.connection())
        .map(|_| ())
        .map_err(|e| {
            self.store
                .database_error(format!("write Matter data for key {key}"), e)
        })
    }

    pub fn delete(&self, key: u16) -> Result<(), StorageError> {
        sql_query("DELETE FROM blobs WHERE key = ?")
            .bind::<Integer, _>(i32::from(key))
            .execute(&mut *self.store.connection())
            .map(|_| ())
            .map_err(|e| {
                self.store
                    .database_error(format!("delete Matter data for key {key}"), e)
            })
    }
}

pub(super) fn delete_range(connection: &mut SqliteConnection, keys: Range<u16>) -> QueryResult<()> {
    sql_query("DELETE FROM blobs WHERE key >= ? AND key < ?")
        .bind::<Integer, _>(i32::from(keys.start))
        .bind::<Integer, _>(i32::from(keys.end))
        .execute(connection)?;
    Ok(())
}
