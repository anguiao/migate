//! Storage-private codec for a device's committed native capabilities.

use crate::xiaomi::capability::{NativeDescription, RawDescription};
use diesel::result::{Error, QueryResult};
use native::WireNative;

mod native;

pub(super) fn encode(native: &NativeDescription) -> QueryResult<String> {
    serde_json::to_string(&WireNative::from_native(native))
        .map_err(|error| Error::SerializationError(error.into()))
}

pub(super) fn decode(json: &str, raw: &RawDescription) -> QueryResult<NativeDescription> {
    let wire: WireNative =
        serde_json::from_str(json).map_err(|error| Error::DeserializationError(error.into()))?;
    wire.into_native(raw).map_err(super::invalid_record)
}
