use super::{codec, expect_one, invalid_record};
use crate::{
    configuration::CommittedConfiguration,
    device::DeviceKey,
    storage::schema::device_admission,
    xiaomi::capability::{NativeDescription, RawDescription},
};
use diesel::{
    prelude::*,
    result::{Error, QueryResult},
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn load(
    db: &mut SqliteConnection,
    configuration: &mut CommittedConfiguration,
) -> QueryResult<()> {
    let mut devices: BTreeMap<_, _> = configuration
        .devices
        .iter_mut()
        .map(|device| (&device.key, &mut device.native))
        .collect();
    for row in device_admission::table
        .select(AdmissionRow::as_select())
        .order(device_admission::table.primary_key())
        .load(db)?
    {
        let (raw, native) = row.decode()?;
        if native.is_some() {
            let slot = devices
                .remove(&raw.key)
                .ok_or_else(|| invalid_record("Missing admitted device identity"))?;
            *slot = native;
        }
        configuration.descriptions.push(raw);
    }
    Ok(())
}

pub(super) fn save(
    db: &mut SqliteConnection,
    before: &CommittedConfiguration,
    next: &CommittedConfiguration,
    confirmed: &BTreeSet<DeviceKey>,
) -> QueryResult<()> {
    let mut previous: BTreeMap<_, _> = before
        .admissions()
        .map(|entry| (&entry.0.key, entry))
        .collect();
    for (raw, native) in next.admissions() {
        let old = previous.remove(&raw.key);
        if old == Some((raw, native)) {
            continue;
        }
        if old.is_none() && !confirmed.contains(&raw.key) {
            return Err(invalid_record("Device admission is not confirmed"));
        }
        AdmissionRow::encode(raw, native)?.save(db, old.is_some())?;
    }
    for key in previous.into_keys() {
        diesel::delete(device_admission::table.find((&key.source, &key.id)))
            .execute(db)
            .and_then(expect_one)?;
    }
    Ok(())
}

#[derive(Queryable, Selectable, Identifiable, Insertable, AsChangeset)]
#[diesel(table_name = device_admission, primary_key(source, device_id), treat_none_as_null = true)]
struct AdmissionRow {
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
    fn save(&self, db: &mut SqliteConnection, existing: bool) -> QueryResult<()> {
        if existing {
            diesel::update(self).set(self).execute(db)
        } else {
            diesel::insert_into(device_admission::table)
                .values(self)
                .execute(db)
        }
        .and_then(expect_one)
    }

    fn encode(raw: &RawDescription, native: Option<&NativeDescription>) -> QueryResult<Self> {
        Ok(Self {
            source: raw.key.source.clone(),
            device_id: raw.key.id.clone(),
            model: raw.model.clone(),
            name: raw.name.clone(),
            instance_type: raw.instance_type.clone(),
            diagnostic: raw.diagnostic.as_ref().map(ToString::to_string),
            instance_json: serde_json::to_string(&raw.instance)
                .map_err(|error| Error::SerializationError(error.into()))?,
            native_json: native.map(codec::encode).transpose()?,
        })
    }

    fn decode(self) -> QueryResult<(RawDescription, Option<NativeDescription>)> {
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
