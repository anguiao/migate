use crate::xiaomi::capability::{RawDescription, SourceDescription};
use std::{error::Error, fmt};

use crate::{
    configuration::Scope,
    device::DeviceKey,
    storage::XiaomiRecord,
    xiaomi::{
        capability::CapabilityError,
        cloud::{CloudClient, CloudError},
        discovery::DiscoverySnapshot,
        mijia::{MijiaClient, OwnedHome},
    },
};

#[derive(Debug)]
pub(in crate::xiaomi) enum CatalogError {
    NoLocalHome,
    MultipleLocalHomes,
    BoundHomeMissing,
    InvalidScope,
    TargetMissing,
    Cloud(CloudError),
    Description(CloudError),
    Capability(CapabilityError),
}

impl fmt::Display for CatalogError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoLocalHome => {
                formatter.write_str("no owned Xiaomi home matches a local gateway")
            }
            Self::MultipleLocalHomes => {
                formatter.write_str("multiple owned Xiaomi homes match local gateways")
            }
            Self::BoundHomeMissing => {
                formatter.write_str("bound Xiaomi home is missing from the catalog")
            }
            Self::TargetMissing => {
                formatter.write_str("target device is missing from locally matched Xiaomi homes")
            }
            Self::InvalidScope => formatter.write_str("invalid Xiaomi account or home scope"),
            Self::Cloud(error) | Self::Description(error) => error.fmt(formatter),
            Self::Capability(error) => error.fmt(formatter),
        }
    }
}

impl Error for CatalogError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Cloud(error) | Self::Description(error) => Some(error),
            Self::Capability(error) => Some(error),
            _ => None,
        }
    }
}

/// Select a local owned home before examining any device membership.
/// Home fields and uniqueness are validated by the cloud directory reader.
pub(in crate::xiaomi) fn select_local_home(
    snapshot: &DiscoverySnapshot,
    homes: &[OwnedHome],
    uid: &str,
) -> Result<OwnedHome, CatalogError> {
    local_homes(snapshot, homes, uid)
        .min_by(|left, right| left.home_id.cmp(&right.home_id))
        .cloned()
        .ok_or(CatalogError::NoLocalHome)
}

pub(in crate::xiaomi) fn select_unique_local_home<'a>(
    snapshot: &'a DiscoverySnapshot,
    homes: &'a [OwnedHome],
    uid: &'a str,
) -> Result<&'a OwnedHome, CatalogError> {
    let mut matched = local_homes(snapshot, homes, uid);
    let home = matched.next().ok_or(CatalogError::NoLocalHome)?;
    if matched.next().is_some() {
        return Err(CatalogError::MultipleLocalHomes);
    }
    Ok(home)
}

fn local_homes<'a>(
    snapshot: &'a DiscoverySnapshot,
    homes: &'a [OwnedHome],
    uid: &'a str,
) -> impl Iterator<Item = &'a OwnedHome> {
    homes.iter().filter(move |home| {
        home.uid == uid
            && snapshot
                .gateways
                .iter()
                .any(|gateway| gateway.group_id == home.group_id)
    })
}

/// A missing selected home is a scope failure, never an empty member list.
pub(in crate::xiaomi) fn current_home(
    homes: &[OwnedHome],
    scope: &Scope,
) -> Result<OwnedHome, CatalogError> {
    homes
        .iter()
        .find(|home| home.uid == scope.uid && home.home_id == scope.home_id)
        .cloned()
        .ok_or(CatalogError::BoundHomeMissing)
}

/// Load a selected home's member description and optional cloud name.
/// Persistence and availability belong to the adapter.
pub(in crate::xiaomi) async fn load_device(
    cloud: &CloudClient,
    mijia: &MijiaClient,
    credentials: &XiaomiRecord,
    home: &OwnedHome,
    did: &str,
) -> Result<SourceDescription, CatalogError> {
    if home.uid != credentials.uid {
        return Err(CatalogError::InvalidScope);
    }
    if !home.dids.iter().any(|member| member == did) {
        return Err(CatalogError::TargetMissing);
    }
    let session = &credentials.mijia;
    let details = mijia
        .get_device(session, home, did)
        .await
        .map_err(CatalogError::Cloud)?
        .ok_or(CatalogError::TargetMissing)?;
    let instance = cloud
        .get_instance(&details.instance_type)
        .await
        .map_err(CatalogError::Description)?;
    let raw = RawDescription::new(
        DeviceKey::new("xiaomi", did),
        details.model,
        details.name,
        details.instance_type,
        instance,
        None,
    )
    .map_err(CatalogError::Capability)?;
    raw.recognize(false).map_err(CatalogError::Capability)
}
