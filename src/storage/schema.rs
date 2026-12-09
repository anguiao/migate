//! Creation and validation of the current database schema.

use super::StorageError;
use diesel::{prelude::*, sql_query, sql_types::BigInt, sqlite::SqliteConnection};
use std::path::{self, Path};
use url::Url;

/// Current application schema version.
pub(super) const CURRENT_VERSION: i64 = 14;

pub(super) const SCHEMA: &str = include_str!("schema.sql");
pub(super) const FILE_NAME: &str = "state.db";

pub(super) fn file_url(path: &Path) -> Result<Url, StorageError> {
    let absolute = path::absolute(path)
        .map_err(|error| StorageError::new(path, "resolve database path", error))?;
    Url::from_file_path(absolute)
        .map_err(|()| StorageError::new(path, "open database", "invalid SQLite file path"))
}

/// Inspect only the saved format before SQLite can recover a journal or the
/// caller can change permissions. The format never changes during normal use.
pub(super) fn validate_file(path: &Path) -> Result<(), StorageError> {
    let mut url = file_url(path)?;
    url.query_pairs_mut().append_pair("immutable", "1");
    let mut db = SqliteConnection::establish(url.as_str()).map_err(|_| {
        StorageError::new(
            path,
            "validate database schema",
            "Database version cannot be read",
        )
    })?;
    validate(&mut db, path)
}

/// Accept only the current schema version; reject other formats untouched.
fn validate(connection: &mut SqliteConnection, path: &Path) -> Result<(), StorageError> {
    #[derive(QueryableByName)]
    struct Version {
        #[diesel(sql_type = BigInt)]
        user_version: i64,
    }

    let operation = "validate database schema";
    let version = sql_query("PRAGMA user_version")
        .get_result::<Version>(connection)
        .map_err(|_| StorageError::new(path, operation, "Database version cannot be read"))?;
    if version.user_version != CURRENT_VERSION {
        return Err(StorageError::new(
            path,
            operation,
            "Database version is not supported. Choose a new data directory.",
        ));
    }
    Ok(())
}

diesel::table! {
    identity (id) {
        id -> BigInt,
        bridge_id -> Text,
    }
}

diesel::table! {
    xiaomi_account (id) {
        id -> BigInt,
        uid -> Text,
        region -> Text,
    }
}

diesel::table! {
    xiaomi_account_recovery (id) {
        id -> BigInt,
        user_id -> Text,
        c_user_id -> Text,
        pass_token -> Text,
        device_id -> Text,
        user_agent -> Text,
        stopped -> Nullable<Text>,
    }
}

diesel::table! {
    xiaomi_mijia_session (id) {
        id -> BigInt,
        user_id -> Text,
        service_token -> Text,
        ssecurity -> Text,
        user_agent -> Text,
    }
}

diesel::table! {
    xiaomi_ha_client (id) {
        id -> BigInt,
        client_uuid -> Text,
        stopped -> Bool,
    }
}

diesel::table! {
    xiaomi_ha_oauth (id) {
        id -> BigInt,
        redirect_uri -> Text,
        access_token -> Text,
        refresh_token -> Text,
        expires_at -> BigInt,
        refresh_at -> BigInt,
    }
}

diesel::table! {
    xiaomi_hub (id) {
        id -> BigInt,
        virtual_did -> Text,
        private_key_pem -> Text,
        certificate_pem -> Nullable<Text>,
    }
}

diesel::table! {
    xiaomi_lan (did) {
        did -> Text,
        uid -> Text,
        home_id -> Text,
        model -> Text,
        address -> Text,
        token -> Binary,
    }
}

diesel::table! {
    configuration_metadata (id) {
        id -> BigInt,
        uid -> Nullable<Text>,
        home_id -> Nullable<Text>,
        waiting_for_home -> BigInt,
        root_version -> BigInt,
        max_endpoint -> BigInt,
    }
}

diesel::table! {
    device_identity (source, device_id) {
        source -> Text,
        device_id -> Text,
        unique_id -> Text,
        endpoint -> BigInt,
        label -> Text,
        configuration_version -> BigInt,
    }
}

diesel::table! {
    function_reservation (source, device_id, function_id) {
        source -> Text,
        device_id -> Text,
        function_id -> Text,
        endpoint -> BigInt,
    }
}

diesel::table! {
    relay_channel (source, device_id, function_id) {
        source -> Text,
        device_id -> Text,
        function_id -> Text,
        unique_id -> Text,
        label -> Text,
        configuration_version -> BigInt,
        device_type -> Text,
        mode -> Nullable<Text>,
    }
}

diesel::table! {
    device_admission (source, device_id) {
        source -> Text,
        device_id -> Text,
        model -> Text,
        name -> Nullable<Text>,
        instance_type -> Text,
        diagnostic -> Nullable<Text>,
        instance_json -> Text,
        native_json -> Nullable<Text>,
    }
}

diesel::table! {
    light_group (group_did) {
        group_did -> Text,
        record_did -> Text,
        model -> Text,
        instance_type -> Nullable<Text>,
        is_physical -> BigInt,
        active -> BigInt,
        error -> Nullable<Text>,
    }
}

diesel::table! {
    light_group_member (group_did, member_did) {
        group_did -> Text,
        member_did -> Text,
    }
}

diesel::table! {
    split_device (did) {
        did -> Text,
        parent_did -> Text,
        siid -> BigInt,
        name -> Nullable<Text>,
    }
}

diesel::table! {
    sensor_binding (target_source, target_device_id, target_function_id) {
        target_source -> Text,
        target_device_id -> Text,
        target_function_id -> Text,
        sensor_source -> Text,
        sensor_device_id -> Text,
        sensor_function_id -> Text,
    }
}

diesel::table! {
    publication_revocation (source, device_id) {
        source -> Text,
        device_id -> Text,
        reason -> Text,
    }
}
