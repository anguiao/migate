use super::{StorageError, Store, row::Blob, schema::xiaomi_lan};
use crate::{configuration::Scope, xiaomi::lan::Token};
use diesel::{prelude::*, result::QueryResult, sqlite::SqliteConnection};
use std::net::Ipv4Addr;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LanRecord {
    pub(crate) scope: Scope,
    pub(crate) did: String,
    pub(crate) model: String,
    pub(crate) address: Ipv4Addr,
    pub(crate) token: Token,
}

pub(crate) struct LanStore(Store);

#[derive(Queryable, Selectable)]
#[diesel(table_name = xiaomi_lan)]
struct LanRow {
    model: String,
    address: String,
    token: Blob,
}

pub(super) fn clear(db: &mut SqliteConnection) -> QueryResult<()> {
    diesel::delete(xiaomi_lan::table).execute(db)?;
    Ok(())
}

pub(super) fn remove_device(
    db: &mut SqliteConnection,
    scope: &Scope,
    did: &str,
) -> QueryResult<()> {
    diesel::delete(
        xiaomi_lan::table
            .find(did)
            .filter(xiaomi_lan::uid.eq(&scope.uid))
            .filter(xiaomi_lan::home_id.eq(&scope.home_id)),
    )
    .execute(db)
    .map(|_| ())
}

impl LanStore {
    pub(super) fn new(store: Store) -> Self {
        Self(store)
    }

    pub(crate) fn load(&self, scope: &Scope, did: &str) -> Result<Option<LanRecord>, StorageError> {
        let row: Option<LanRow> = xiaomi_lan::table
            .find(did)
            .filter(xiaomi_lan::uid.eq(&scope.uid))
            .filter(xiaomi_lan::home_id.eq(&scope.home_id))
            .select(LanRow::as_select())
            .first(&mut *self.0.connection())
            .optional()
            .map_err(|error| self.0.database_error("load LAN credentials", error))?;
        row.map(
            |LanRow {
                 model,
                 address,
                 token,
             }| {
                let address: Ipv4Addr = address.parse().map_err(|_| {
                    StorageError::new(self.0.path(), "validate LAN credentials", "invalid address")
                })?;
                if address.is_unspecified() || address.is_multicast() || address.is_broadcast() {
                    return Err(StorageError::new(
                        self.0.path(),
                        "validate LAN credentials",
                        "invalid address",
                    ));
                }
                let token = token.0.try_into().map(Token::from_bytes).map_err(|_| {
                    StorageError::new(self.0.path(), "validate LAN credentials", "invalid token")
                })?;
                Ok(LanRecord {
                    scope: scope.clone(),
                    did: did.into(),
                    model,
                    address,
                    token,
                })
            },
        )
        .transpose()
    }

    /// Only a successfully authenticated record may be supplied here.
    pub(crate) fn save(&self, record: &LanRecord) -> Result<(), StorageError> {
        let address = record.address.to_string();
        let values = (
            xiaomi_lan::uid.eq(record.scope.uid.as_str()),
            xiaomi_lan::home_id.eq(record.scope.home_id.as_str()),
            xiaomi_lan::model.eq(record.model.as_str()),
            xiaomi_lan::address.eq(address.as_str()),
            xiaomi_lan::token.eq(record.token.bytes().as_slice()),
        );
        diesel::insert_into(xiaomi_lan::table)
            .values((xiaomi_lan::did.eq(&record.did), values))
            .on_conflict(xiaomi_lan::did)
            .do_update()
            .set(values)
            .execute(&mut *self.0.connection())
            .map(|_| ())
            .map_err(|error| self.0.database_error("save LAN credentials", error))
    }

    pub(crate) fn remove_scope(&self, scope: &Scope) -> Result<(), StorageError> {
        diesel::delete(
            xiaomi_lan::table
                .filter(xiaomi_lan::uid.eq(&scope.uid))
                .filter(xiaomi_lan::home_id.eq(&scope.home_id)),
        )
        .execute(&mut *self.0.connection())
        .map(|_| ())
        .map_err(|error| self.0.database_error("remove LAN scope", error))
    }

    pub(crate) fn remove(&self, did: &str) -> Result<(), StorageError> {
        diesel::delete(xiaomi_lan::table.find(did))
            .execute(&mut *self.0.connection())
            .map(|_| ())
            .map_err(|error| self.0.database_error("remove LAN credentials", error))
    }
}
