use super::{FunctionId, expect_one, function_id, invalid_record, rows::*};
use crate::{
    configuration::CommittedConfiguration,
    device::DeviceKey,
    storage::schema::{
        configuration_metadata, device_admission, device_identity, function_reservation,
        light_group, light_group_member, relay_channel, sensor_binding, split_device,
    },
    xiaomi::capability::{NativeDescription, RawDescription},
};
use diesel::{prelude::*, result::QueryResult, sqlite::SqliteConnection};
use std::collections::{BTreeMap, BTreeSet};

type DeviceId<'a> = (&'a str, &'a str);
type Admission<'a> = (&'a RawDescription, Option<&'a NativeDescription>);

#[derive(Default)]
struct Rows<'a> {
    devices: BTreeMap<DeviceId<'a>, DeviceRow>,
    functions: BTreeMap<FunctionId<'a>, i64>,
    relays: BTreeMap<FunctionId<'a>, RelayRow>,
    admissions: BTreeMap<DeviceId<'a>, Admission<'a>>,
    groups: BTreeMap<&'a str, GroupRow>,
    members: BTreeSet<(&'a str, &'a str)>,
    splits: BTreeMap<&'a str, SplitRow>,
    bindings: BTreeMap<FunctionId<'a>, SensorBindingRow>,
}

impl<'a> From<&'a CommittedConfiguration> for Rows<'a> {
    fn from(configuration: &'a CommittedConfiguration) -> Self {
        let mut rows = Self::default();
        let mut native = BTreeMap::new();
        for device in &configuration.devices {
            let source = device.key.source.as_str();
            let did = device.key.id.as_str();
            rows.devices.insert((source, did), device.into());
            native.insert(&device.key, device.native.as_ref());
            for function in &device.functions {
                rows.functions.insert(
                    (source, did, function.id.as_str()),
                    i64::from(function.endpoint),
                );
            }
        }
        for raw in &configuration.descriptions {
            rows.admissions.insert(
                (raw.key.source.as_str(), raw.key.id.as_str()),
                (raw, native.get(&raw.key).copied().flatten()),
            );
        }
        for relay in &configuration.relay_channels {
            rows.relays.insert(function_id(&relay.key), relay.into());
        }
        for group in &configuration.groups {
            rows.groups.insert(&group.group_did, group.into());
            rows.members.extend(
                group
                    .members
                    .iter()
                    .map(|did| (group.group_did.as_str(), did.as_str())),
            );
        }
        for split in &configuration.split_devices {
            rows.splits.insert(&split.did, split.into());
        }
        for (target, sensor) in &configuration.sensor_bindings {
            rows.bindings.insert(
                function_id(target),
                SensorBindingRow::from_keys(target, sensor),
            );
        }
        rows
    }
}

pub(super) fn configuration(
    db: &mut SqliteConnection,
    current: &CommittedConfiguration,
    next: &CommittedConfiguration,
    confirmed_admissions: &BTreeSet<DeviceKey>,
) -> QueryResult<()> {
    if next.max_endpoint < current.max_endpoint {
        return Err(invalid_record("Endpoint allocation cannot go backwards"));
    }
    let scope_changed = current.scope != next.scope;
    let before = if scope_changed && current.scope.is_some() {
        // A DID can be present on both sides of the change. Cascading
        // foreign keys remove the old identities, links and reservations.
        diesel::delete(device_identity::table).execute(db)?;
        diesel::delete(device_admission::table).execute(db)?;
        diesel::delete(light_group::table).execute(db)?;
        diesel::delete(split_device::table).execute(db)?;
        Rows::default()
    } else {
        Rows::from(current)
    };
    let after = Rows::from(next);
    remove_rows(db, &before, &after)?;
    write_rows(db, &before, &after, confirmed_admissions)?;

    if scope_changed
        || current.waiting_for_home != next.waiting_for_home
        || current.root_version != next.root_version
        || current.max_endpoint != next.max_endpoint
    {
        let (uid, home_id) = next
            .scope
            .as_ref()
            .map(|scope| (Some(scope.uid.as_str()), Some(scope.home_id.as_str())))
            .unwrap_or((None, None));
        expect_one(
            diesel::update(configuration_metadata::table.find(1))
                .set((
                    configuration_metadata::uid.eq(uid),
                    configuration_metadata::home_id.eq(home_id),
                    configuration_metadata::waiting_for_home.eq(i64::from(next.waiting_for_home)),
                    configuration_metadata::root_version.eq(i64::from(next.root_version)),
                    configuration_metadata::max_endpoint.eq(i64::from(next.max_endpoint)),
                ))
                .execute(db)?,
        )?;
    }
    Ok(())
}

fn remove_rows(db: &mut SqliteConnection, before: &Rows<'_>, after: &Rows<'_>) -> QueryResult<()> {
    for &key in removed(&before.bindings, &after.bindings) {
        expect_one(diesel::delete(sensor_binding::table.find(key)).execute(db)?)?;
    }
    for &key in removed(&before.relays, &after.relays) {
        expect_one(diesel::delete(relay_channel::table.find(key)).execute(db)?)?;
    }
    for &key in removed(&before.functions, &after.functions) {
        expect_one(diesel::delete(function_reservation::table.find(key)).execute(db)?)?;
    }
    for &key in removed(&before.devices, &after.devices) {
        expect_one(diesel::delete(device_identity::table.find(key)).execute(db)?)?;
    }
    for &key in removed(&before.admissions, &after.admissions) {
        expect_one(diesel::delete(device_admission::table.find(key)).execute(db)?)?;
    }
    for &key in before.members.difference(&after.members) {
        expect_one(diesel::delete(light_group_member::table.find(key)).execute(db)?)?;
    }
    for &key in removed(&before.groups, &after.groups) {
        expect_one(diesel::delete(light_group::table.find(key)).execute(db)?)?;
    }
    Ok(())
}

fn write_rows(
    db: &mut SqliteConnection,
    before: &Rows<'_>,
    after: &Rows<'_>,
    confirmed_admissions: &BTreeSet<DeviceKey>,
) -> QueryResult<()> {
    for (&key, row, existing) in changed(&before.devices, &after.devices) {
        let count = if existing {
            diesel::update(device_identity::table.find(key))
                .set(row)
                .execute(db)?
        } else {
            diesel::insert_into(device_identity::table)
                .values(row)
                .execute(db)?
        };
        expect_one(count)?;
    }
    for (&(source, device_id, function_id), &endpoint, existing) in
        changed(&before.functions, &after.functions)
    {
        let count = if existing {
            diesel::update(function_reservation::table.find((source, device_id, function_id)))
                .set(function_reservation::endpoint.eq(endpoint))
                .execute(db)?
        } else {
            diesel::insert_into(function_reservation::table)
                .values((
                    function_reservation::source.eq(source),
                    function_reservation::device_id.eq(device_id),
                    function_reservation::function_id.eq(function_id),
                    function_reservation::endpoint.eq(endpoint),
                ))
                .execute(db)?
        };
        expect_one(count)?;
    }
    for (&key, row, existing) in changed(&before.relays, &after.relays) {
        let count = if existing {
            diesel::update(relay_channel::table.find(key))
                .set(row)
                .execute(db)?
        } else {
            diesel::insert_into(relay_channel::table)
                .values(row)
                .execute(db)?
        };
        expect_one(count)?;
    }
    for (&key, &(raw, native), existing) in changed(&before.admissions, &after.admissions) {
        if !existing && !confirmed_admissions.contains(&raw.key) {
            return Err(invalid_record("Device admission is not confirmed"));
        }
        let row = AdmissionRow::encode(raw, native)?;
        let count = if existing {
            diesel::update(device_admission::table.find(key))
                .set(&row)
                .execute(db)?
        } else {
            diesel::insert_into(device_admission::table)
                .values(&row)
                .execute(db)?
        };
        expect_one(count)?;
    }
    for (&key, row, existing) in changed(&before.groups, &after.groups) {
        let count = if existing {
            diesel::update(light_group::table.find(key))
                .set(row)
                .execute(db)?
        } else {
            diesel::insert_into(light_group::table)
                .values(row)
                .execute(db)?
        };
        expect_one(count)?;
    }
    for &(group_did, member_did) in after.members.difference(&before.members) {
        expect_one(
            diesel::insert_into(light_group_member::table)
                .values((
                    light_group_member::group_did.eq(group_did),
                    light_group_member::member_did.eq(member_did),
                ))
                .execute(db)?,
        )?;
    }
    write_splits(db, &before.splits, &after.splits)?;
    for (&key, row, existing) in changed(&before.bindings, &after.bindings) {
        write_sensor_binding(db, key, row, existing)?;
    }
    Ok(())
}

fn write_splits(
    db: &mut SqliteConnection,
    before: &BTreeMap<&str, SplitRow>,
    after: &BTreeMap<&str, SplitRow>,
) -> QueryResult<()> {
    // Release moved channels before assigning them to any DID in the new directory.
    for (&did, previous) in before {
        if after
            .get(did)
            .is_none_or(|next| previous.channel() != next.channel())
        {
            expect_one(diesel::delete(split_device::table.find(did)).execute(db)?)?;
        }
    }
    for (&did, row) in after {
        let count = match before.get(did) {
            Some(previous) if previous.channel() == row.channel() => {
                if previous.name == row.name {
                    continue;
                }
                diesel::update(split_device::table.find(did))
                    .set(split_device::name.eq(row.name.as_deref()))
                    .execute(db)?
            }
            _ => diesel::insert_into(split_device::table)
                .values(row)
                .execute(db)?,
        };
        expect_one(count)?;
    }
    Ok(())
}

pub(super) fn write_sensor_binding(
    db: &mut SqliteConnection,
    key: FunctionId<'_>,
    row: &SensorBindingRow,
    existing: bool,
) -> QueryResult<()> {
    let count = if existing {
        diesel::update(sensor_binding::table.find(key))
            .set(row)
            .execute(db)?
    } else {
        diesel::insert_into(sensor_binding::table)
            .values(row)
            .execute(db)?
    };
    expect_one(count)
}

fn removed<'a, K: Ord, V>(
    before: &'a BTreeMap<K, V>,
    after: &'a BTreeMap<K, V>,
) -> impl Iterator<Item = &'a K> {
    before.keys().filter(|key| !after.contains_key(*key))
}

fn changed<'a, K: Ord, V: PartialEq>(
    before: &'a BTreeMap<K, V>,
    after: &'a BTreeMap<K, V>,
) -> impl Iterator<Item = (&'a K, &'a V, bool)> {
    after.iter().filter_map(|(key, row)| match before.get(key) {
        Some(previous) if previous == row => None,
        previous => Some((key, row, previous.is_some())),
    })
}
