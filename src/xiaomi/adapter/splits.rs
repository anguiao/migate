use crate::{configuration::SplitDevice, xiaomi::mijia::CloudDeviceCatalog};
use std::collections::BTreeSet;

pub(super) fn retained(splits: &[SplitDevice], home: &BTreeSet<String>) -> Vec<SplitDevice> {
    splits
        .iter()
        .filter(|split| home.contains(&split.did))
        .cloned()
        .map(|mut split| {
            if !home.contains(&split.parent_did) {
                split.name = None;
            }
            split
        })
        .collect()
}

/// Preserve only split records that occur in the selected home's directory.
/// The parent need not be listed there for an alias to be excluded.
pub(super) fn selected(
    catalog: &CloudDeviceCatalog,
    home: &BTreeSet<String>,
    known: &[SplitDevice],
) -> Result<Vec<SplitDevice>, &'static str> {
    let mut channels = BTreeSet::new();
    let mut splits = Vec::new();
    for record in &catalog.devices {
        let Some(split) = &record.split else { continue };
        if !home.contains(&record.did) {
            continue;
        }
        if known
            .iter()
            .any(|alias| alias.did == record.did && alias.parent_did != split.parent_did)
        {
            return Err("panel split conflicts with its confirmed parent");
        }
        if record.did == split.parent_did
            || !channels.insert((split.parent_did.as_str(), split.siid))
        {
            return Err("conflicting panel split records");
        }
        splits.push(SplitDevice {
            did: record.did.clone(),
            parent_did: split.parent_did.clone(),
            siid: split.siid,
            name: if home.contains(&split.parent_did) {
                record.name.clone()
            } else {
                None
            },
        });
    }
    Ok(splits)
}
