use super::{
    MijiaClient, MijiaSession,
    response::{Members, Room, description, null_list, valid_description},
};
use crate::xiaomi::{cloud::CloudError, http::Identifier, lan::Token};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};
use std::{
    collections::{HashMap, HashSet},
    net::Ipv4Addr,
};

pub(super) const DEVICE_BATCH_SIZE: usize = 150;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::xiaomi) struct OwnedHome {
    pub(in crate::xiaomi) uid: String,
    pub(in crate::xiaomi) home_id: String,
    pub(in crate::xiaomi) group_id: String,
    pub(in crate::xiaomi) dids: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::xiaomi) struct OwnedHomes {
    pub(in crate::xiaomi) uid: Option<String>,
    pub(in crate::xiaomi) homes: Vec<OwnedHome>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::xiaomi) struct CloudDevice {
    pub(in crate::xiaomi) did: String,
    pub(in crate::xiaomi) name: Option<String>,
    pub(in crate::xiaomi) model: String,
    pub(in crate::xiaomi) instance_type: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::xiaomi) struct CloudDeviceInfo {
    pub(in crate::xiaomi) did: String,
    pub(in crate::xiaomi) model: String,
    pub(in crate::xiaomi) instance_type: String,
    pub(in crate::xiaomi) online: bool,
    pub(in crate::xiaomi) lan: LanCredentials,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::xiaomi) struct LanCandidate {
    pub(in crate::xiaomi) address: Ipv4Addr,
    pub(in crate::xiaomi) token: Token,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::xiaomi) enum LanCredentials {
    Unknown,
    NotIp,
    Missing,
    Invalid,
    Candidate(LanCandidate),
}

fn lan_credentials(details: &Map<String, Value>) -> LanCredentials {
    let pid = details.get("pid");
    let is_ip = pid.and_then(Value::as_u64) == Some(0) || pid.and_then(Value::as_str) == Some("0");
    let parent = details.get("parent_id");
    if parent.is_some_and(|value| !value.is_null() && value.as_str() != Some("")) {
        return LanCredentials::NotIp;
    }
    if pid.is_none() {
        return LanCredentials::Unknown;
    }
    if !is_ip {
        return LanCredentials::NotIp;
    }
    let (Some(address), Some(token)) = (details.get("localip"), details.get("token")) else {
        return LanCredentials::Missing;
    };
    let Some(address) = address
        .as_str()
        .and_then(|value| value.parse::<Ipv4Addr>().ok())
    else {
        return LanCredentials::Invalid;
    };
    let Some(token) = token.as_str().and_then(Token::parse) else {
        return LanCredentials::Invalid;
    };
    if address.is_unspecified() || address.is_multicast() || address.is_broadcast() {
        return LanCredentials::Invalid;
    }
    LanCredentials::Candidate(LanCandidate { address, token })
}

pub(crate) fn group_id(uid: &str, home_id: &str) -> String {
    let digest = Sha1::digest(format!("{uid}central_service{home_id}"));
    digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Deserialize)]
struct HomesResponse {
    #[serde(deserialize_with = "null_list")]
    homelist: Vec<HomeRecord>,
    has_more: Option<bool>,
    max_id: Option<String>,
}

#[derive(Deserialize)]
struct HomeRecord {
    uid: Identifier,
    id: Identifier,
    #[serde(default, deserialize_with = "null_list")]
    dids: Vec<String>,
    roomlist: Vec<Room>,
}

#[derive(Deserialize)]
struct MembersResponse {
    #[serde(deserialize_with = "null_list")]
    info: Vec<MemberRecord>,
    has_more: Option<bool>,
    max_id: Option<String>,
}

#[derive(Deserialize)]
struct MemberRecord {
    id: Identifier,
    #[serde(flatten)]
    members: Members,
}

#[derive(Deserialize)]
struct DevicesResponse {
    #[serde(deserialize_with = "null_list")]
    list: Vec<DeviceRecord>,
    has_more: Option<bool>,
    next_start_did: Option<String>,
}

#[derive(Deserialize)]
struct DeviceRecord {
    #[serde(deserialize_with = "description")]
    did: String,
    #[serde(flatten)]
    details: Map<String, Value>,
}

#[derive(Deserialize)]
struct DeviceDescription {
    #[serde(deserialize_with = "description")]
    model: String,
    #[serde(deserialize_with = "description")]
    spec_type: String,
}

#[derive(Deserialize)]
struct DeviceDetails {
    #[serde(flatten)]
    description: DeviceDescription,
    name: Option<String>,
}

#[derive(Deserialize)]
struct HomeDevicesResponse {
    list: Vec<DeviceRecord>,
    has_more: Option<bool>,
    next_start_did: Option<String>,
}

#[derive(Deserialize)]
struct DeviceInfo {
    #[serde(flatten)]
    description: DeviceDescription,
    #[serde(rename = "isOnline")]
    online: bool,
}

#[derive(Default)]
pub(super) struct Pagination {
    cursors: HashSet<String>,
}

impl Pagination {
    pub(super) fn advance(
        &mut self,
        has_more: Option<bool>,
        cursor: Option<String>,
        operation: &'static str,
    ) -> Result<Option<String>, CloudError> {
        if !has_more.unwrap_or(false) {
            return Ok(None);
        }
        let cursor = cursor
            .filter(|cursor| !cursor.is_empty())
            .ok_or_else(|| CloudError::protocol(operation))?;
        if !self.cursors.insert(cursor.clone()) {
            return Err(CloudError::protocol(operation));
        }
        Ok(Some(cursor))
    }
}

impl MijiaClient {
    /// Read only owned homes. Other homes can be returned by the API, but no
    /// device details are requested while collecting this directory.
    pub(in crate::xiaomi) async fn get_owned_homes(
        &self,
        credential: &MijiaSession,
    ) -> Result<OwnedHomes, CloudError> {
        let operation = "read owned Xiaomi homes";
        let result: HomesResponse = self.protected_post(operation, "/app/v2/homeroom/gethome", credential, json!({
            "limit":150, "fetch_share":false, "fetch_share_dev":false, "plat_form":0, "app_ver":9
        })).await?;
        let mut catalog = OwnedHomes {
            uid: None,
            homes: Vec::new(),
        };
        let mut home_indices = HashMap::new();
        let mut seen_members = HashSet::new();
        for record in result.homelist {
            let uid = record.uid.into_string();
            let home_id = record.id.into_string();
            if !valid_description(&uid)
                || !valid_description(&home_id)
                || catalog.uid.as_ref().is_some_and(|known| *known != uid)
                || home_indices
                    .insert(home_id.clone(), catalog.homes.len())
                    .is_some()
            {
                return Err(CloudError::protocol(operation));
            }
            catalog.uid = Some(uid.clone());
            let mut dids = Vec::new();
            for did in record
                .dids
                .into_iter()
                .chain(record.roomlist.into_iter().flat_map(|room| room.dids))
            {
                if !valid_description(&did) {
                    return Err(CloudError::protocol(operation));
                }
                if seen_members.insert((home_id.clone(), did.clone())) {
                    dids.push(did);
                }
            }
            catalog.homes.push(OwnedHome {
                group_id: group_id(&uid, &home_id),
                uid,
                home_id,
                dids,
            });
        }
        let mut pages = Pagination::default();
        let mut cursor = pages.advance(result.has_more, result.max_id, operation)?;
        while let Some(start_id) = cursor {
            let result: MembersResponse = self
                .protected_post(
                    operation,
                    "/app/v2/homeroom/get_dev_room_page",
                    credential,
                    json!({"start_id":start_id,"limit":150}),
                )
                .await?;
            for record in result.info {
                let id = record.id.into_string();
                let index = home_indices
                    .get(&id)
                    .ok_or_else(|| CloudError::protocol(operation))?;
                for did in record.members.into_dids() {
                    if !valid_description(&did) {
                        return Err(CloudError::protocol(operation));
                    }
                    if seen_members.insert((id.clone(), did.clone())) {
                        catalog.homes[*index].dids.push(did);
                    }
                }
            }
            cursor = pages.advance(result.has_more, result.max_id, operation)?;
        }
        Ok(catalog)
    }

    pub(super) async fn device_list_page<T: DeserializeOwned>(
        &self,
        credential: &MijiaSession,
        dids: &[impl Serialize],
        cursor: Option<&str>,
        operation: &'static str,
    ) -> Result<T, CloudError> {
        let mut body =
            json!({"limit":200,"get_split_device":true,"get_third_device":true,"dids":dids});
        if let Some(cursor) = cursor {
            body["start_did"] = json!(cursor);
        }
        self.protected_post(operation, "/app/v2/home/device_list_page", credential, body)
            .await
    }

    /// Read every device-information page for the requested home members.
    /// Missing members remain absent from this result: only the owned-home
    /// directory establishes membership, and an absent record is not online.
    pub(in crate::xiaomi) async fn get_home_devices(
        &self,
        credential: &MijiaSession,
        home: &OwnedHome,
        requested_dids: &[String],
    ) -> Result<Vec<CloudDeviceInfo>, CloudError> {
        let operation = "read Xiaomi home device information";
        let members = home.dids.iter().map(String::as_str).collect::<HashSet<_>>();
        let mut targets = HashSet::new();
        for did in requested_dids {
            if !valid_description(did)
                || !members.contains(did.as_str())
                || !targets.insert(did.as_str())
            {
                return Err(CloudError::input(operation));
            }
        }
        let mut devices = Vec::new();
        let mut seen = HashSet::new();
        for dids in requested_dids.chunks(DEVICE_BATCH_SIZE) {
            let mut cursor = None;
            let mut pages = Pagination::default();
            loop {
                let result: HomeDevicesResponse = self
                    .device_list_page(credential, dids, cursor.as_deref(), operation)
                    .await?;
                for record in result.list {
                    if !targets.contains(record.did.as_str()) {
                        continue;
                    }
                    if !seen.insert(record.did.clone()) {
                        return Err(CloudError::protocol(operation));
                    }
                    let lan = lan_credentials(&record.details);
                    let details: DeviceInfo = serde_json::from_value(Value::Object(record.details))
                        .map_err(|_| CloudError::protocol(operation))?;
                    devices.push(CloudDeviceInfo {
                        did: record.did,
                        model: details.description.model,
                        instance_type: details.description.spec_type,
                        online: details.online,
                        lan,
                    });
                }
                cursor = pages.advance(
                    result.has_more,
                    result.next_start_did.filter(|did| valid_description(did)),
                    operation,
                )?;
                if cursor.is_none() {
                    break;
                }
            }
        }
        Ok(devices)
    }

    /// The caller selects a home using local discovery before reaching this
    /// boundary. Restrict every page to the requested member DID.
    pub(in crate::xiaomi) async fn get_device(
        &self,
        credential: &MijiaSession,
        home: &OwnedHome,
        did: &str,
    ) -> Result<Option<CloudDevice>, CloudError> {
        if !home.dids.iter().any(|member| member == did) {
            return Ok(None);
        }
        let operation = "read Xiaomi device description";
        let mut cursor = None;
        let mut pages = Pagination::default();
        let mut found = None;
        loop {
            let result: DevicesResponse = self
                .device_list_page(credential, &[did], cursor.as_deref(), operation)
                .await?;
            for record in result.list {
                if record.did == did {
                    let details: DeviceDetails =
                        serde_json::from_value(Value::Object(record.details))
                            .map_err(|_| CloudError::protocol(operation))?;
                    found = Some(CloudDevice {
                        did: record.did,
                        name: details.name.filter(|name| {
                            !name.trim().is_empty() && !name.chars().any(char::is_control)
                        }),
                        model: details.description.model,
                        instance_type: details.description.spec_type,
                    });
                }
            }
            cursor = pages.advance(result.has_more, result.next_start_did, operation)?;
            if cursor.is_none() {
                return Ok(found);
            }
        }
    }
}
