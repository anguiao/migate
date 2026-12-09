use super::{expect_one, function_id, rows::SensorBindingRow, write::write_sensor_binding};
use crate::{
    configuration::RelayChannel,
    device::{DeviceKey, FunctionKey},
    storage::{
        DeviceStore, StorageError,
        schema::{configuration_metadata, device_identity, relay_channel, sensor_binding},
    },
};
use diesel::prelude::*;

impl DeviceStore {
    pub(crate) fn rename_device(&self, key: &DeviceKey, label: &str) -> Result<(), StorageError> {
        diesel::update(device_identity::table.find((&key.source, &key.id)))
            .set(device_identity::label.eq(label))
            .execute(&mut *self.store.connection())
            .and_then(expect_one)
            .map_err(|error| self.store.database_error("write device label", error))
    }

    pub(crate) fn rename_relay(&self, key: &FunctionKey, label: &str) -> Result<(), StorageError> {
        diesel::update(relay_channel::table.find(function_id(key)))
            .set(relay_channel::label.eq(label))
            .execute(&mut *self.store.connection())
            .and_then(expect_one)
            .map_err(|error| self.store.database_error("write relay label", error))
    }

    pub(crate) fn map_relay(
        &self,
        channel: &RelayChannel,
        root_version: Option<u32>,
    ) -> Result<(), StorageError> {
        self.store
            .connection()
            .transaction(|db| {
                expect_one(
                    diesel::update(relay_channel::table.find(function_id(&channel.key)))
                        .set((
                            relay_channel::device_type.eq(channel.device_type.as_str()),
                            root_version.map(|_| {
                                relay_channel::configuration_version
                                    .eq(i64::from(channel.configuration_version))
                            }),
                        ))
                        .execute(db)?,
                )?;
                if let Some(root_version) = root_version {
                    expect_one(
                        diesel::update(configuration_metadata::table.find(1))
                            .set(configuration_metadata::root_version.eq(i64::from(root_version)))
                            .execute(db)?,
                    )?;
                }
                Ok(())
            })
            .map_err(|error| self.store.database_error("write relay mapping", error))
    }

    pub(crate) fn bind_sensor(
        &self,
        target: &FunctionKey,
        sensor: &FunctionKey,
        replacing: bool,
    ) -> Result<(), StorageError> {
        write_sensor_binding(
            &mut self.store.connection(),
            function_id(target),
            &SensorBindingRow::from_keys(target, sensor),
            replacing,
        )
        .map_err(|error| self.store.database_error("write sensor binding", error))
    }

    pub(crate) fn unbind_sensor(&self, target: &FunctionKey) -> Result<(), StorageError> {
        diesel::delete(sensor_binding::table.find(function_id(target)))
            .execute(&mut *self.store.connection())
            .and_then(expect_one)
            .map_err(|error| self.store.database_error("remove sensor binding", error))
    }
}
