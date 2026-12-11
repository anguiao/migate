use crate::{
    configuration::SplitDevice,
    xiaomi::mijia::{CloudDeviceCatalog, CloudSplit},
};
use std::collections::BTreeSet;

pub(super) fn retained(splits: &[SplitDevice], home: &BTreeSet<String>) -> Vec<SplitDevice> {
    splits
        .iter()
        .filter(|split| home.contains(&split.did) && home.contains(&split.parent_did))
        .cloned()
        .collect()
}

/// Save only channels whose alias and panel both belong to the selected home.
pub(super) fn selected(
    catalog: &CloudDeviceCatalog,
    home: &BTreeSet<String>,
    known: &[SplitDevice],
) -> Result<Vec<SplitDevice>, &'static str> {
    let mut channels = BTreeSet::new();
    let mut splits = Vec::new();
    for record in &catalog.devices {
        let Some(CloudSplit::Channel { parent_did, siid }) = &record.split else {
            continue;
        };
        if !home.contains(&record.did) || !home.contains(parent_did) {
            continue;
        }
        if known
            .iter()
            .any(|alias| alias.did == record.did && &alias.parent_did != parent_did)
        {
            return Err("panel split conflicts with its confirmed parent");
        }
        if !channels.insert((parent_did, siid)) {
            return Err("conflicting panel split records");
        }
        splits.push(SplitDevice {
            did: record.did.clone(),
            parent_did: parent_did.clone(),
            siid: *siid,
            name: record.name.clone(),
        });
    }
    Ok(splits)
}
