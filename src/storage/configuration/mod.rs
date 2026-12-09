//! Relational storage of the committed topology and its durable settings.

use super::{StorageError, device::DeviceStore, lan};
use crate::{
    configuration::CommittedConfiguration,
    device::{DeviceKey, FunctionKey},
};
use diesel::{
    prelude::*,
    result::{Error, QueryResult},
};
use std::{collections::BTreeSet, ops::Range};

mod codec;
mod load;
mod rows;
mod settings;
mod write;

type FunctionId<'a> = (&'a str, &'a str, &'a str);

impl DeviceStore {
    pub(crate) fn load_configuration(&self) -> Result<CommittedConfiguration, StorageError> {
        self.store
            .connection()
            .transaction(load::configuration)
            .map_err(|error| {
                self.store
                    .database_error("load bridge configuration", error)
            })
    }

    /// Commit topology changes and any subscription reset together.
    pub(crate) fn commit_configuration(
        &self,
        current: &CommittedConfiguration,
        configuration: &CommittedConfiguration,
        confirmed_admissions: &BTreeSet<DeviceKey>,
        subscription_keys: Option<Range<u16>>,
    ) -> Result<(), StorageError> {
        self.store
            .connection()
            .transaction(|db| {
                if current.scope.is_some() && current.scope != configuration.scope {
                    lan::clear(db)?;
                }
                write::configuration(db, current, configuration, confirmed_admissions)?;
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
                write::configuration(db, current, next, &BTreeSet::new())
            })
            .map_err(|error| self.store.database_error("withdraw device sources", error))
    }
}

fn function_id(key: &FunctionKey) -> FunctionId<'_> {
    (&key.device.source, &key.device.id, &key.id)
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
