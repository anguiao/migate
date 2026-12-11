//! Account-wide device directory with native group and panel split metadata.
//!
//! The Xiaomi device-list endpoint is not scoped to a home and may return
//! records for any home owned by the account. This boundary therefore reads
//! the complete directory without a DID filter and leaves home selection to
//! the caller, which owns the authoritative home directory.

use super::{
    MijiaClient, MijiaSession,
    catalog::Pagination,
    response::{description, null_list, valid_description},
};
use crate::xiaomi::cloud::CloudError;
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, Visitor},
};
use serde_json::{json, value::RawValue};
use std::{
    collections::{HashMap, HashSet},
    fmt,
};

/// A complete account device directory read.
///
/// An `Ok` value was read from every directory page without a request or
/// envelope failure, so it is an authoritative snapshot and absences may be
/// treated as deletions. Any page failure returns `Err` and no partial
/// snapshot; callers must keep the previous confirmed state instead.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::xiaomi) struct CloudDeviceCatalog {
    pub(in crate::xiaomi) devices: Vec<CloudCatalogDevice>,
}

/// One device record of the account directory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::xiaomi) struct CloudCatalogDevice {
    pub(in crate::xiaomi) did: String,
    pub(in crate::xiaomi) name: Option<String>,
    pub(in crate::xiaomi) model: String,
    /// MIoT instance type, or `None` when the directory record has no usable
    /// description. Absence is a capability metadata gap and never invalidates
    /// the record's identity or group membership.
    pub(in crate::xiaomi) instance_type: Option<String>,
    /// Online observation from the directory record. Missing or invalid
    /// values fail the whole snapshot instead of defaulting to online.
    pub(in crate::xiaomi) online: bool,
    pub(in crate::xiaomi) group: CloudGroupStatus,
    pub(in crate::xiaomi) split: Option<CloudSplit>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::xiaomi) enum CloudSplit {
    Channel {
        parent_did: String,
        siid: u32,
    },
    /// Explicit split record without a matching panel in this catalog.
    Unmatched,
}

/// Native group membership read status for one directory record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::xiaomi) enum CloudGroupStatus {
    /// The record carries no `member_list` and is an ordinary device.
    NotGroup,
    /// The record carries a well-formed membership. An empty member list is a
    /// confirmed empty relation, not a read failure.
    Confirmed(CloudGroupMembership),
    /// The record carries a `member_list` that could not be trusted. Callers
    /// keep the last confirmed relation instead of treating it as empty.
    Failed,
}

/// A confirmed native group relation. Members are sorted by DID so directory
/// ordering cannot change the value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::xiaomi) struct CloudGroupMembership {
    /// Authoritative group identity from `member_list.group_did`.
    pub(in crate::xiaomi) group_did: String,
    /// Distinguishes physical from virtual groups; never inferred from model.
    pub(in crate::xiaomi) is_physical: bool,
    pub(in crate::xiaomi) members: Vec<String>,
}

#[derive(Deserialize)]
struct CatalogResponse {
    #[serde(deserialize_with = "null_list")]
    list: Vec<CatalogRecord>,
    has_more: Option<bool>,
    next_start_did: Option<String>,
}

#[derive(Deserialize)]
struct CatalogRecord {
    #[serde(deserialize_with = "description")]
    did: String,
    #[serde(deserialize_with = "description")]
    model: String,
    #[serde(default, deserialize_with = "optional_description")]
    spec_type: Option<String>,
    #[serde(rename = "isOnline")]
    online: bool,
    name: Option<String>,
    extra: Option<Box<RawValue>>,
}

/// The `extra` field is inspected while it is still raw so duplicate keys
/// inside its nested membership object cannot be silently collapsed.
#[derive(Deserialize)]
struct RawExtra {
    #[serde(default, deserialize_with = "present_raw")]
    member_list: Option<Box<RawValue>>,
    #[serde(default, deserialize_with = "present_raw")]
    split: Option<Box<RawValue>>,
}

#[derive(Deserialize)]
struct RawSplit {
    #[serde(rename = "parentId", default, deserialize_with = "present_raw")]
    parent_id: Option<Box<RawValue>>,
    #[serde(rename = "moduleId", default, deserialize_with = "present_raw")]
    module_id: Option<Box<RawValue>>,
}

struct SplitParent {
    did: String,
    siid: Option<u32>,
}

fn present_raw<'de, D>(deserializer: D) -> Result<Option<Box<RawValue>>, D::Error>
where
    D: Deserializer<'de>,
{
    Box::<RawValue>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
struct RawMemberList {
    #[serde(deserialize_with = "description")]
    group_did: String,
    status: String,
    #[serde(deserialize_with = "member_ship")]
    member_ship: Vec<String>,
    is_physical: bool,
}

impl MijiaClient {
    /// Read every page of the account device directory, including native
    /// group membership and panel split metadata, without a DID filter.
    ///
    /// `Ok` is a complete authoritative snapshot: request, pagination, cursor
    /// and envelope failures return `Err` instead of a partial result. The
    /// caller selects the owned home by comparing record DIDs with its home
    /// directory; the response is never labeled as belonging to one home.
    pub(in crate::xiaomi) async fn get_device_catalog(
        &self,
        credential: &MijiaSession,
    ) -> Result<CloudDeviceCatalog, CloudError> {
        let operation = "read Xiaomi device catalog";
        let mut devices = Vec::new();
        let mut parent_records = HashMap::new();
        let mut split_parents = Vec::new();
        let mut pages = Pagination::default();
        let mut cursor = None;
        loop {
            let mut body = json!({"limit":200,"get_split_device":true,"get_third_device":true});
            if let Some(start_did) = &cursor {
                body["start_did"] = json!(start_did);
            }
            let raw = self
                .protected_post_raw(operation, "/app/v2/home/device_list_page", credential, body)
                .await?;
            let response: CatalogResponse =
                serde_json::from_str(raw.get()).map_err(|_| CloudError::protocol(operation))?;
            for record in response.list {
                let panel = record
                    .spec_type
                    .as_deref()
                    .is_some_and(crate::xiaomi::capability::is_load_panel_type);
                let split = if panel || record.spec_type.is_none() {
                    match read_split_parent(record.extra.as_deref()) {
                        Ok(Some(parent)) => {
                            split_parents.push((devices.len(), parent));
                            Some(CloudSplit::Unmatched)
                        }
                        Err(()) if panel => return Err(CloudError::protocol(operation)),
                        _ => None,
                    }
                } else {
                    None
                };
                if parent_records
                    .insert(record.did.clone(), split.is_none().then_some(devices.len()))
                    .is_some()
                {
                    return Err(CloudError::protocol(operation));
                }
                let group = read_group(record.extra.as_deref());
                devices.push(CloudCatalogDevice {
                    did: record.did,
                    name: record.name.filter(|name| {
                        !name.trim().is_empty() && !name.chars().any(char::is_control)
                    }),
                    model: record.model,
                    instance_type: record.spec_type,
                    online: record.online,
                    group,
                    split,
                });
            }
            cursor = pages.advance(
                response.has_more,
                response.next_start_did.filter(|did| valid_description(did)),
                operation,
            )?;
            if cursor.is_none() {
                break;
            }
        }
        // A split's panel may appear on a later page.
        for (index, parent) in split_parents {
            let Some(&Some(root)) = parent_records.get(&parent.did) else {
                continue;
            };
            let child_type = devices[index].instance_type.as_deref();
            match devices[root].instance_type.as_deref().or(child_type) {
                Some(urn) if crate::xiaomi::capability::is_load_panel_type(urn) => {
                    devices[index].split = Some(CloudSplit::Channel {
                        parent_did: parent.did,
                        siid: parent.siid.ok_or_else(|| CloudError::protocol(operation))?,
                    });
                }
                // Other device types also use Xiaomi's split metadata.
                Some(_) if child_type.is_none() => devices[index].split = None,
                _ => {}
            }
        }
        resolve_group_identity_conflicts(&mut devices);
        devices.sort_by(|left, right| left.did.cmp(&right.did));
        Ok(CloudDeviceCatalog { devices })
    }
}

fn read_split_parent(extra: Option<&RawValue>) -> Result<Option<SplitParent>, ()> {
    let Some(extra) = extra else { return Ok(None) };
    if !is_object(extra) {
        return Err(());
    }
    let extra: RawExtra = serde_json::from_str(extra.get()).map_err(|_| ())?;
    let Some(split) = extra.split else {
        return Ok(None);
    };
    if !is_object(&split) {
        return Err(());
    }
    let split: RawSplit = serde_json::from_str(split.get()).map_err(|_| ())?;
    match (split.parent_id, split.module_id) {
        (None, None) => Ok(None),
        (Some(parent), module_id) => {
            let did: String = serde_json::from_str(parent.get()).map_err(|_| ())?;
            if !valid_description(&did) {
                return Err(());
            }
            let siid = module_id
                .and_then(|value| serde_json::from_str::<u32>(value.get()).ok())
                .filter(|siid| *siid != 0);
            Ok(Some(SplitParent { did, siid }))
        }
        _ => Err(()),
    }
}

/// Treat an empty instance type as an absent description. Control characters
/// and non-string types remain boundary errors.
fn optional_description<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    match Option::<String>::deserialize(deserializer)? {
        Some(value) if value.is_empty() => Ok(None),
        Some(value) if value.chars().any(char::is_control) => {
            Err(de::Error::custom("invalid description"))
        }
        value => Ok(value),
    }
}

fn read_group(extra: Option<&RawValue>) -> CloudGroupStatus {
    let Some(extra) = extra else {
        return CloudGroupStatus::NotGroup;
    };
    if !is_object(extra) {
        return CloudGroupStatus::Failed;
    }
    let Ok(extra) = serde_json::from_str::<RawExtra>(extra.get()) else {
        return CloudGroupStatus::Failed;
    };
    let Some(member_list) = extra.member_list else {
        return CloudGroupStatus::NotGroup;
    };
    read_member_list(&member_list)
}

fn read_member_list(member_list: &RawValue) -> CloudGroupStatus {
    if !is_object(member_list) {
        return CloudGroupStatus::Failed;
    }
    let Ok(member_list) = serde_json::from_str::<RawMemberList>(member_list.get()) else {
        return CloudGroupStatus::Failed;
    };
    if member_list.status != "1"
        || member_list
            .member_ship
            .iter()
            .any(|member| member == &member_list.group_did)
    {
        return CloudGroupStatus::Failed;
    }
    let mut members = member_list.member_ship;
    members.sort();
    CloudGroupStatus::Confirmed(CloudGroupMembership {
        group_did: member_list.group_did,
        is_physical: member_list.is_physical,
        members,
    })
}

/// A derived struct can also deserialize from a JSON sequence; group data is
/// only valid in a JSON object.
fn is_object(raw: &RawValue) -> bool {
    raw.get().trim_start().starts_with('{')
}

/// A group identity is authoritative only when exactly one record claims it.
/// Duplicate or conflicting claims become read failures for the involved
/// records so other groups keep their confirmations, while duplicate device
/// records are rejected by the caller before reaching this point.
fn resolve_group_identity_conflicts(devices: &mut [CloudCatalogDevice]) {
    let record_dids = devices
        .iter()
        .map(|device| device.did.clone())
        .collect::<HashSet<_>>();
    let mut group_counts = HashMap::new();
    for device in devices.iter() {
        if let CloudGroupStatus::Confirmed(group) = &device.group {
            *group_counts
                .entry(group.group_did.clone())
                .or_insert(0usize) += 1;
        }
    }
    for device in devices.iter_mut() {
        let failed = match &device.group {
            CloudGroupStatus::Confirmed(group) => {
                group_counts[group.group_did.as_str()] > 1
                    || (group.group_did != device.did
                        && record_dids.contains(group.group_did.as_str()))
            }
            _ => false,
        };
        if failed {
            device.group = CloudGroupStatus::Failed;
        }
    }
}

fn member_ship<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    struct MemberShip;

    impl<'de> Visitor<'de> for MemberShip {
        type Value = Vec<String>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a map of member DIDs to status strings")
        }

        fn visit_map<A>(self, mut entries: A) -> Result<Self::Value, A::Error>
        where
            A: MapAccess<'de>,
        {
            let mut seen = HashSet::new();
            let mut members = Vec::new();
            while let Some((did, status)) = entries.next_entry::<String, String>()? {
                if status != "1" || !valid_description(&did) || !seen.insert(did.clone()) {
                    return Err(de::Error::custom("invalid group member"));
                }
                members.push(did);
            }
            Ok(members)
        }
    }

    deserializer.deserialize_map(MemberShip)
}
