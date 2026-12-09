use super::{invalid_record, rows::*};
use crate::{
    configuration::{
        CommittedConfiguration, CommittedDevice, CommittedFunction, RelayChannel, Scope,
        SplitDevice,
    },
    device::{DeviceKey, FunctionKey},
    storage::schema::{
        configuration_metadata, device_admission, device_identity, function_reservation,
        light_group, light_group_member, relay_channel, sensor_binding, split_device,
    },
};
use diesel::{
    prelude::*,
    result::{Error, QueryResult},
    sqlite::SqliteConnection,
};
use std::collections::BTreeMap;

pub(super) fn configuration(db: &mut SqliteConnection) -> QueryResult<CommittedConfiguration> {
    let mut metadata = configuration_metadata::table
        .select(MetadataRow::as_select())
        .limit(2)
        .load(db)?
        .into_iter();
    let metadata_row = metadata.next().ok_or(Error::NotFound)?;
    if metadata_row.id != 1 || metadata.next().is_some() {
        return Err(invalid_record("Invalid configuration metadata"));
    }
    let waiting_for_home = decode_flag(metadata_row.waiting_for_home)?;
    let scope = match (metadata_row.uid, metadata_row.home_id) {
        (Some(uid), Some(home_id)) => Some(Scope { uid, home_id }),
        (None, None) if !waiting_for_home => None,
        _ => return Err(invalid_record("Incomplete home scope")),
    };

    let mut devices = BTreeMap::new();
    for row in device_identity::table
        .select(DeviceRow::as_select())
        .order(device_identity::table.primary_key())
        .load(db)?
    {
        let key = DeviceKey::new(row.source, row.device_id);
        let device = CommittedDevice {
            key: key.clone(),
            unique_id: row.unique_id,
            endpoint: number(row.endpoint)?,
            label: row.label,
            configuration_version: number(row.configuration_version)?,
            functions: Vec::new(),
            native: None,
        };
        devices.insert(key, device);
    }

    // Reservations are allocated in increasing order and retain that order
    // when later recognitions append new functions to an existing device.
    for row in function_reservation::table
        .select(FunctionRow::as_select())
        .order((
            function_reservation::source,
            function_reservation::device_id,
            function_reservation::endpoint,
        ))
        .load(db)?
    {
        let key = DeviceKey::new(row.source, row.device_id);
        let device = devices
            .get_mut(&key)
            .ok_or_else(|| invalid_record("Missing device identity"))?;
        device.functions.push(CommittedFunction {
            id: row.function_id,
            endpoint: number(row.endpoint)?,
        });
    }

    let mut descriptions = Vec::new();
    for row in device_admission::table
        .select(AdmissionRow::as_select())
        .order(device_admission::table.primary_key())
        .load(db)?
    {
        let (raw, native) = row.decode()?;
        if let Some(native) = native {
            let device = devices
                .get_mut(&raw.key)
                .ok_or_else(|| invalid_record("Missing admitted device identity"))?;
            device.native = Some(native);
        }
        descriptions.push(raw);
    }

    let mut relay_channels = Vec::new();
    for row in relay_channel::table
        .select(RelayRow::as_select())
        .order(relay_channel::table.primary_key())
        .load(db)?
    {
        let device_type = row.device_type()?;
        let mode = row.mode()?;
        let key = FunctionKey::new(DeviceKey::new(row.source, row.device_id), row.function_id);
        let function = devices
            .get(&key.device)
            .and_then(|device| {
                device
                    .functions
                    .iter()
                    .find(|function| function.id == key.id)
            })
            .ok_or_else(|| invalid_record("Missing relay function reservation"))?;
        relay_channels.push(RelayChannel {
            scope: scope
                .clone()
                .ok_or_else(|| invalid_record("Missing relay home scope"))?,
            key,
            endpoint: function.endpoint,
            unique_id: row.unique_id,
            label: row.label,
            configuration_version: number(row.configuration_version)?,
            mode,
            device_type,
        });
    }

    let mut groups = light_group::table
        .select(GroupRow::as_select())
        .order(light_group::group_did)
        .load(db)?
        .into_iter()
        .map(|row| Ok((row.group_did.clone(), row.into_group()?)))
        .collect::<QueryResult<BTreeMap<_, _>>>()?;
    for row in light_group_member::table
        .select(GroupMemberRow::as_select())
        .order(light_group_member::table.primary_key())
        .load(db)?
    {
        groups
            .get_mut(&row.group_did)
            .ok_or_else(|| invalid_record("Missing light group"))?
            .members
            .push(row.member_did);
    }

    let split_devices = split_device::table
        .select(SplitRow::as_select())
        .order(split_device::did)
        .load(db)?
        .into_iter()
        .map(|row| {
            Ok(SplitDevice {
                did: row.did,
                parent_did: row.parent_did,
                siid: number(row.siid)?,
                name: row.name,
            })
        })
        .collect::<QueryResult<Vec<_>>>()?;
    let sensor_bindings = sensor_binding::table
        .select(SensorBindingRow::as_select())
        .order(sensor_binding::table.primary_key())
        .load(db)?
        .into_iter()
        .map(SensorBindingRow::into_keys)
        .collect();

    let configuration = CommittedConfiguration {
        scope,
        waiting_for_home,
        root_version: number(metadata_row.root_version)?,
        max_endpoint: number(metadata_row.max_endpoint)?,
        devices: devices.into_values().collect(),
        descriptions,
        groups: groups.into_values().collect(),
        split_devices,
        relay_channels,
        sensor_bindings,
    };
    configuration.validate().map_err(invalid_record)?;
    Ok(configuration)
}

fn number<T>(value: i64) -> QueryResult<T>
where
    T: TryFrom<i64, Error = std::num::TryFromIntError>,
{
    T::try_from(value).map_err(|error| Error::DeserializationError(error.into()))
}
