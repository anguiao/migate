// JSON object keys are strings. Store each target and sensor as a pair of function keys.
use crate::device::FunctionKey;
use serde::{Deserialize, Deserializer, Serializer, de::Error};
use std::collections::BTreeMap;

pub(super) fn serialize<S: Serializer>(
    bindings: &BTreeMap<FunctionKey, FunctionKey>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(bindings.iter())
}

pub(super) fn deserialize<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<FunctionKey, FunctionKey>, D::Error> {
    let mut bindings = BTreeMap::new();
    for (target, sensor) in Vec::<(FunctionKey, FunctionKey)>::deserialize(deserializer)? {
        if bindings.insert(target, sensor).is_some() {
            return Err(D::Error::custom("Duplicate sensor binding target"));
        }
    }
    Ok(bindings)
}
