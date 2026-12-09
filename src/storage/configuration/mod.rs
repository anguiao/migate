//! Private schema 13 codec and transactions for the singleton configuration.
//!
//! The stored JSON is a storage-private encoding: every layer is tagged and
//! rejects unknown fields and missing required values, and decoded values are
//! re-created through the domain constructors. Consumers only see valid
//! configuration values.

use super::{
    StorageError,
    device::DeviceStore,
    schema::{bridge_configuration, publication_revocation},
};
use crate::{
    configuration::{CommittedConfiguration, Revocation},
    device::DeviceKey,
};
use diesel::{prelude::*, result::Error};
use std::collections::BTreeSet;

mod codec;
use codec::{decode, encode};

#[derive(Queryable, Selectable)]
#[diesel(table_name = publication_revocation)]
struct RevocationRow {
    source: String,
    device_id: String,
    reason: String,
}

impl DeviceStore {
    /// Load the complete committed configuration. The singleton record is
    /// validated through the domain constructors before it is returned.
    pub(crate) fn load_configuration(&self) -> Result<CommittedConfiguration, StorageError> {
        let operation = "load bridge configuration";
        let json = bridge_configuration::table
            .find(1)
            .select(bridge_configuration::json)
            .first::<String>(&mut *self.store.connection())
            .map_err(|error| self.store.database_error(operation, error))?;
        decode(&json).map_err(|error| self.invalid(operation, error))
    }

    /// Persist the complete next configuration and clear the revocations
    /// confirmed again in the same transaction. The value is already a valid
    /// planned configuration; only the record write and the tombstone clears
    /// happen here. A failure leaves the previous record and every tombstone
    /// untouched.
    pub(crate) fn commit_configuration(
        &self,
        configuration: &CommittedConfiguration,
        clear_revocations: &[DeviceKey],
    ) -> Result<(), StorageError> {
        self.commit_configuration_with_reset(configuration, clear_revocations, None)
    }

    /// Commit source and effective state with any protocol subscription reset.
    pub(crate) fn commit_configuration_with_reset(
        &self,
        configuration: &CommittedConfiguration,
        clear_revocations: &[DeviceKey],
        subscription_keys: Option<std::ops::Range<u16>>,
    ) -> Result<(), StorageError> {
        let operation = "commit bridge configuration";
        let json = encode(configuration).map_err(|error| self.invalid(operation, error))?;
        self.store
            .connection()
            .transaction(|db| {
                if let Some(keys) = subscription_keys {
                    super::matter::delete_range(db, keys)?;
                }
                let changed = diesel::update(bridge_configuration::table.find(1))
                    .set(bridge_configuration::json.eq(&json))
                    .execute(db)?;
                if changed != 1 {
                    return Err(Error::NotFound);
                }
                for key in clear_revocations {
                    diesel::delete(publication_revocation::table.find((&key.source, &key.id)))
                        .execute(db)?;
                }
                Ok(())
            })
            .map_err(|error| self.store.database_error(operation, error))
    }

    /// Write focused revocation tombstones before the main configuration commit.
    pub(crate) fn record_revocations(
        &self,
        revocations: &[Revocation],
    ) -> Result<(), StorageError> {
        let operation = "record revocation";
        for revocation in revocations {
            validate_key(&revocation.key)
                .and_then(|()| validate_text(&revocation.reason))
                .map_err(|error| self.invalid(operation, error))?;
        }
        self.store
            .connection()
            .transaction(|db| {
                for revocation in revocations {
                    diesel::replace_into(publication_revocation::table)
                        .values((
                            publication_revocation::source.eq(&revocation.key.source),
                            publication_revocation::device_id.eq(&revocation.key.id),
                            publication_revocation::reason.eq(&revocation.reason),
                        ))
                        .execute(db)?;
                }
                Ok(())
            })
            .map_err(|error| self.store.database_error(operation, error))
    }

    /// Read every durable revocation tombstone. Corrupted or duplicated
    /// records fail the load instead of being treated as valid authority.
    pub(crate) fn load_revocations(&self) -> Result<Vec<Revocation>, StorageError> {
        let operation = "load revocations";
        let rows = publication_revocation::table
            .select(RevocationRow::as_select())
            .order((
                publication_revocation::source,
                publication_revocation::device_id,
            ))
            .load(&mut *self.store.connection())
            .map_err(|error| self.store.database_error(operation, error))?;
        let mut revocations = Vec::new();
        for RevocationRow {
            source,
            device_id,
            reason,
        } in rows
        {
            let key = DeviceKey::new(source, device_id);
            validate_key(&key)
                .and_then(|()| validate_text(&reason))
                .map_err(|error| self.invalid(operation, error))?;
            revocations.push(Revocation { key, reason });
        }
        let mut unique = BTreeSet::new();
        if !revocations
            .iter()
            .all(|revocation| unique.insert(revocation.key.clone()))
        {
            return Err(self.invalid(operation, "Stored revocation is duplicated"));
        }
        Ok(revocations)
    }
}

fn validate_text(value: &str) -> Result<(), &'static str> {
    if value.is_empty() || value.chars().any(char::is_control) {
        Err("Stored device metadata is invalid")
    } else {
        Ok(())
    }
}

fn validate_key(key: &DeviceKey) -> Result<(), &'static str> {
    validate_text(&key.source)?;
    validate_text(&key.id)
}
