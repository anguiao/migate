//! Household settings and per-device admissions share a transaction when topology changes.

use super::{StorageError, device::DeviceStore, lan};
use crate::{
    configuration::CommittedConfiguration, device::DeviceKey, storage::schema::device_admission,
};
use diesel::{
    prelude::*,
    result::{Error, QueryResult},
};
use std::{collections::BTreeSet, ops::Range};

mod admissions;
mod codec;
mod home;

impl DeviceStore {
    pub(crate) fn load_configuration(&self) -> Result<CommittedConfiguration, StorageError> {
        self.store
            .connection()
            .transaction(|db| {
                let mut configuration = home::load(db)?;
                admissions::load(db, &mut configuration)?;
                configuration.validate().map_err(invalid_record)?;
                Ok(configuration)
            })
            .map_err(|error| {
                self.store
                    .database_error("load bridge configuration", error)
            })
    }

    /// Persist a user setting without reading or encoding device descriptions.
    pub(crate) fn save_settings(
        &self,
        configuration: &CommittedConfiguration,
    ) -> Result<(), StorageError> {
        home::save(&mut self.store.connection(), configuration)
            .map_err(|error| self.store.database_error("save home settings", error))
    }

    /// Commit the planned topology and any subscription reset together.
    /// Sensor bindings are edited through settings and removed with their owning devices.
    pub(crate) fn commit_topology(
        &self,
        current: &CommittedConfiguration,
        configuration: &CommittedConfiguration,
        confirmed_admissions: &BTreeSet<DeviceKey>,
        subscription_keys: Option<Range<u16>>,
    ) -> Result<(), StorageError> {
        self.store
            .connection()
            .transaction(|db| {
                save_topology(db, current, configuration, confirmed_admissions)?;
                if let Some(keys) = subscription_keys {
                    super::matter::delete_range(db, keys)?;
                }
                Ok(())
            })
            .map_err(|error| {
                self.store
                    .database_error("commit bridge configuration", error)
            })
    }

    /// Commit an authoritative loss of access separately from ordinary topology updates.
    pub(crate) fn withdraw_sources<'a>(
        &self,
        current: &CommittedConfiguration,
        next: &CommittedConfiguration,
        keys: impl IntoIterator<Item = &'a DeviceKey>,
    ) -> Result<(), StorageError> {
        self.store
            .connection()
            .transaction(|db| {
                if let Some(scope) = &current.scope {
                    for key in keys {
                        lan::remove_device(db, scope, &key.id)?;
                    }
                }
                save_topology(db, current, next, &BTreeSet::new())
            })
            .map_err(|error| self.store.database_error("withdraw device sources", error))
    }
}

fn save_topology(
    db: &mut SqliteConnection,
    current: &CommittedConfiguration,
    next: &CommittedConfiguration,
    confirmed: &BTreeSet<DeviceKey>,
) -> QueryResult<()> {
    if current == next {
        return Ok(());
    }
    if next.max_endpoint < current.max_endpoint {
        return Err(invalid_record("Endpoint allocation cannot go backwards"));
    }
    if current.scope.is_some() && current.scope != next.scope {
        lan::clear(db)?;
        diesel::delete(device_admission::table).execute(db)?;
        admissions::save(db, &CommittedConfiguration::empty(), next, confirmed)?;
    } else {
        admissions::save(db, current, next, confirmed)?;
    }
    home::save(db, next)
}

fn invalid_record(reason: &'static str) -> Error {
    Error::DeserializationError(reason.into())
}

fn expect_one(count: usize) -> QueryResult<()> {
    if count != 1 {
        return Err(Error::NotFound);
    }
    Ok(())
}
