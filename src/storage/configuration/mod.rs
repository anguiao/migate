//! Relational storage of the committed topology and its durable settings.

use super::{StorageError, device::DeviceStore, schema::publication_revocation};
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
mod revocation;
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

    /// Persist the candidate's changes while leaving tombstones and protocol
    /// subscriptions untouched unless the same transaction commits.
    pub(crate) fn commit_configuration(
        &self,
        current: &CommittedConfiguration,
        configuration: &CommittedConfiguration,
        confirmed_admissions: &BTreeSet<DeviceKey>,
        clear_revocations: &[DeviceKey],
        subscription_keys: Option<Range<u16>>,
    ) -> Result<(), StorageError> {
        self.store
            .connection()
            .transaction(|db| {
                if let Some(keys) = subscription_keys {
                    super::matter::delete_range(db, keys)?;
                }
                write::configuration(db, current, configuration, confirmed_admissions)?;
                for key in clear_revocations {
                    diesel::delete(publication_revocation::table.find((&key.source, &key.id)))
                        .execute(db)?;
                }
                Ok(())
            })
            .map_err(|error| {
                self.store
                    .database_error("commit bridge configuration", error)
            })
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
