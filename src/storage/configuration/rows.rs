use super::codec;
use crate::{
    configuration::{CommittedDevice, GroupRelation, RelayChannel, RelayType, SplitDevice},
    device::{DeviceKey, FunctionKey, RelayMode},
    storage::schema::{
        configuration_metadata, device_admission, device_identity, function_reservation,
        light_group, light_group_member, relay_channel, sensor_binding, split_device,
    },
    xiaomi::capability::{NativeDescription, RawDescription},
};
use diesel::{
    prelude::*,
    result::{Error, QueryResult},
};

#[derive(Queryable, Selectable)]
#[diesel(table_name = configuration_metadata)]
pub(super) struct MetadataRow {
    pub id: i64,
    pub uid: Option<String>,
    pub home_id: Option<String>,
    pub waiting_for_home: i64,
    pub root_version: i64,
    pub max_endpoint: i64,
}

#[derive(Queryable, Selectable, Insertable, AsChangeset, Eq, PartialEq)]
#[diesel(table_name = device_identity, primary_key(source, device_id))]
pub(super) struct DeviceRow {
    pub source: String,
    pub device_id: String,
    pub unique_id: String,
    pub endpoint: i64,
    pub label: String,
    pub configuration_version: i64,
}

impl From<&CommittedDevice> for DeviceRow {
    fn from(device: &CommittedDevice) -> Self {
        Self {
            source: device.key.source.clone(),
            device_id: device.key.id.clone(),
            unique_id: device.unique_id.clone(),
            endpoint: i64::from(device.endpoint),
            label: device.label.clone(),
            configuration_version: i64::from(device.configuration_version),
        }
    }
}

#[derive(Queryable, Selectable, Insertable)]
#[diesel(table_name = function_reservation)]
pub(super) struct FunctionRow {
    pub source: String,
    pub device_id: String,
    pub function_id: String,
    pub endpoint: i64,
}

#[derive(Queryable, Selectable, Insertable, AsChangeset, Eq, PartialEq)]
#[diesel(table_name = relay_channel, primary_key(source, device_id, function_id), treat_none_as_null = true)]
pub(super) struct RelayRow {
    pub source: String,
    pub device_id: String,
    pub function_id: String,
    pub unique_id: String,
    pub label: String,
    pub configuration_version: i64,
    pub device_type: String,
    pub mode: Option<String>,
}

impl From<&RelayChannel> for RelayRow {
    fn from(channel: &RelayChannel) -> Self {
        Self {
            source: channel.key.device.source.clone(),
            device_id: channel.key.device.id.clone(),
            function_id: channel.key.id.clone(),
            unique_id: channel.unique_id.clone(),
            label: channel.label.clone(),
            configuration_version: i64::from(channel.configuration_version),
            device_type: channel.device_type.as_str().to_owned(),
            mode: channel.mode.map(|mode| match mode {
                RelayMode::Wired => "wired".to_owned(),
                RelayMode::Wireless => "wireless".to_owned(),
            }),
        }
    }
}

impl RelayRow {
    pub(super) fn device_type(&self) -> QueryResult<RelayType> {
        match self.device_type.as_str() {
            "switch" => Ok(RelayType::Switch),
            "light" => Ok(RelayType::Light),
            _ => Err(super::invalid_record("Invalid relay mapping")),
        }
    }

    pub(super) fn mode(&self) -> QueryResult<Option<RelayMode>> {
        match self.mode.as_deref() {
            Some("wired") => Ok(Some(RelayMode::Wired)),
            Some("wireless") => Ok(Some(RelayMode::Wireless)),
            None => Ok(None),
            _ => Err(super::invalid_record("Invalid relay mode")),
        }
    }
}

#[derive(Queryable, Selectable, Insertable, AsChangeset)]
#[diesel(table_name = device_admission, primary_key(source, device_id), treat_none_as_null = true)]
pub(super) struct AdmissionRow {
    source: String,
    device_id: String,
    model: String,
    name: Option<String>,
    instance_type: String,
    diagnostic: Option<String>,
    instance_json: String,
    native_json: Option<String>,
}

impl AdmissionRow {
    pub(super) fn encode(
        raw: &RawDescription,
        native: Option<&NativeDescription>,
    ) -> QueryResult<Self> {
        Ok(Self {
            source: raw.key.source.clone(),
            device_id: raw.key.id.clone(),
            model: raw.model.clone(),
            name: raw.name.clone(),
            instance_type: raw.instance_type.clone(),
            diagnostic: raw.diagnostic.clone(),
            instance_json: serde_json::to_string(&raw.instance)
                .map_err(|error| Error::SerializationError(error.into()))?,
            native_json: native.map(codec::encode).transpose()?,
        })
    }

    pub(super) fn decode(self) -> QueryResult<(RawDescription, Option<NativeDescription>)> {
        let instance = serde_json::from_str(&self.instance_json)
            .map_err(|error| Error::DeserializationError(error.into()))?;
        let raw = RawDescription::new(
            DeviceKey::new(self.source, self.device_id),
            self.model,
            self.name,
            self.instance_type,
            instance,
            self.diagnostic,
        )
        .map_err(|error| Error::DeserializationError(error.into()))?;
        let native = self
            .native_json
            .as_deref()
            .map(|json| codec::decode(json, &raw))
            .transpose()?;
        Ok((raw, native))
    }
}

#[derive(Queryable, Selectable, Insertable, AsChangeset, Eq, PartialEq)]
#[diesel(table_name = light_group, primary_key(group_did), treat_none_as_null = true)]
pub(super) struct GroupRow {
    pub group_did: String,
    record_did: String,
    model: String,
    instance_type: Option<String>,
    is_physical: i64,
    active: i64,
    error: Option<String>,
}

impl From<&GroupRelation> for GroupRow {
    fn from(group: &GroupRelation) -> Self {
        Self {
            group_did: group.group_did.clone(),
            record_did: group.record_did.clone(),
            model: group.model.clone(),
            instance_type: group.instance_type.clone(),
            is_physical: i64::from(group.is_physical),
            active: i64::from(group.active),
            error: group.error.clone(),
        }
    }
}

impl GroupRow {
    pub(super) fn into_group(self) -> QueryResult<GroupRelation> {
        Ok(GroupRelation {
            group_did: self.group_did,
            record_did: self.record_did,
            model: self.model,
            instance_type: self.instance_type,
            is_physical: decode_flag(self.is_physical)?,
            active: decode_flag(self.active)?,
            error: self.error,
            members: Vec::new(),
        })
    }
}

#[derive(Queryable, Selectable, Insertable)]
#[diesel(table_name = light_group_member)]
pub(super) struct GroupMemberRow {
    pub group_did: String,
    pub member_did: String,
}

#[derive(Queryable, Selectable, Insertable)]
#[diesel(table_name = split_device)]
pub(super) struct SplitRow {
    pub did: String,
    pub parent_did: String,
    pub siid: i64,
    pub name: Option<String>,
}

impl SplitRow {
    pub(super) fn channel(&self) -> (&str, i64) {
        (&self.parent_did, self.siid)
    }
}

impl From<&SplitDevice> for SplitRow {
    fn from(split: &SplitDevice) -> Self {
        Self {
            did: split.did.clone(),
            parent_did: split.parent_did.clone(),
            siid: i64::from(split.siid),
            name: split.name.clone(),
        }
    }
}

#[derive(Queryable, Selectable, Insertable, AsChangeset, Eq, PartialEq)]
#[diesel(table_name = sensor_binding, primary_key(target_source, target_device_id, target_function_id))]
pub(super) struct SensorBindingRow {
    target_source: String,
    target_device_id: String,
    target_function_id: String,
    sensor_source: String,
    sensor_device_id: String,
    sensor_function_id: String,
}

impl SensorBindingRow {
    pub(super) fn from_keys(target: &FunctionKey, sensor: &FunctionKey) -> Self {
        Self {
            target_source: target.device.source.clone(),
            target_device_id: target.device.id.clone(),
            target_function_id: target.id.clone(),
            sensor_source: sensor.device.source.clone(),
            sensor_device_id: sensor.device.id.clone(),
            sensor_function_id: sensor.id.clone(),
        }
    }

    pub(super) fn into_keys(self) -> (FunctionKey, FunctionKey) {
        (
            FunctionKey::new(
                DeviceKey::new(self.target_source, self.target_device_id),
                self.target_function_id,
            ),
            FunctionKey::new(
                DeviceKey::new(self.sensor_source, self.sensor_device_id),
                self.sensor_function_id,
            ),
        )
    }
}

pub(super) fn decode_flag(value: i64) -> QueryResult<bool> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(super::invalid_record("Invalid SQLite flag")),
    }
}
