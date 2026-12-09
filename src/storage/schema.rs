//! Creation and validation of the current database schema.

use super::StorageError;
use diesel::{prelude::*, sql_query, sql_types::BigInt, sqlite::SqliteConnection};
use std::path::Path;

/// Current application schema version.
pub(super) const CURRENT_VERSION: i64 = 13;

pub(super) const SCHEMA: &str = include_str!("schema.sql");

/// Accept only the current schema version; reject other formats untouched.
pub(super) fn validate(connection: &mut SqliteConnection, path: &Path) -> Result<(), StorageError> {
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
    bridge_configuration (id) {
        id -> BigInt,
        json -> Text,
    }
}

diesel::table! {
    publication_revocation (source, device_id) {
        source -> Text,
        device_id -> Text,
        reason -> Text,
    }
}
