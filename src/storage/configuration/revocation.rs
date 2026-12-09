use crate::{
    configuration::Revocation,
    device::DeviceKey,
    storage::{DeviceStore, StorageError, schema::publication_revocation},
};
use diesel::prelude::*;
use std::collections::BTreeSet;

#[derive(Queryable, Selectable)]
#[diesel(table_name = publication_revocation)]
struct RevocationRow {
    source: String,
    device_id: String,
    reason: String,
}

impl DeviceStore {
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
