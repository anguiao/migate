use super::database::open_database;
use diesel::{
    prelude::*,
    result::QueryResult,
    sql_query,
    sql_types::{BigInt, Bool, Nullable, Text},
    sqlite::SqliteConnection,
};
use migate::{
    storage::{
        AccountRecovery, HaAuthorization, HaClient, RecoveryStop, TokenSet, XiaomiRecord,
        XiaomiStore,
    },
    xiaomi::{
        auth::{AccountClientIdentity, AccountCredentials},
        mijia::MijiaSession,
    },
};

pub fn record() -> XiaomiRecord {
    XiaomiRecord {
        uid: "uid".into(),
        region: "cn".into(),
        recovery: AccountRecovery {
            credentials: AccountCredentials::new(
                "uid".into(),
                "cuser-secret".into(),
                "pass-secret".into(),
                AccountClientIdentity::new("device-id".into(), "agent".into()).unwrap(),
            )
            .unwrap(),
            stop: Some(RecoveryStop::VerificationRequired),
        },
        mijia: MijiaSession::new(
            "uid".into(),
            "service-secret".into(),
            "c2VjdXJpdHk=".into(),
            "agent".into(),
        )
        .unwrap(),
        ha: HaClient {
            client_uuid: "550e8400-e29b-41d4-a716-446655440000".into(),
            authorization: HaAuthorization {
                redirect_uri:
                    "http://homeassistant.local:8123/api/webhook/0123456789abcdef0123456789abcdef"
                        .into(),
                tokens: TokenSet {
                    access_token: "access-secret".into(),
                    refresh_token: "refresh-secret".into(),
                    expires_at: 2_000_000_000,
                    refresh_at: 1_900_000_000,
                },
            },
            stopped: true,
        },
        hub: None,
    }
}

/// Seed a fresh process-test database without exposing unconditional writes in the library.
pub fn seed(store: &XiaomiStore, record: &XiaomiRecord) {
    open_database(store.path())
        .transaction(|db| write_record(db, record))
        .unwrap();
}

fn write_record(db: &mut SqliteConnection, record: &XiaomiRecord) -> QueryResult<()> {
    sql_query("INSERT INTO xiaomi_account (id, uid, region) VALUES (1, ?, ?)")
        .bind::<Text, _>(&record.uid)
        .bind::<Text, _>(&record.region)
        .execute(db)?;
    let recovery = &record.recovery;
    let credentials = &recovery.credentials;
    let stop = recovery.stop.map(|stop| match stop {
        RecoveryStop::Rejected => "rejected",
        RecoveryStop::VerificationRequired => "verification_required",
    });
    sql_query(
        "INSERT INTO xiaomi_account_recovery
         (id, user_id, c_user_id, pass_token, device_id, user_agent, stopped)
         VALUES (1, ?, ?, ?, ?, ?, ?)",
    )
    .bind::<Text, _>(credentials.user_id())
    .bind::<Text, _>(credentials.c_user_id())
    .bind::<Text, _>(credentials.pass_token())
    .bind::<Text, _>(credentials.identity().device_id())
    .bind::<Text, _>(credentials.identity().user_agent())
    .bind::<Nullable<Text>, _>(stop)
    .execute(db)?;
    let session = &record.mijia;
    sql_query(
        "INSERT INTO xiaomi_mijia_session (id, user_id, service_token, ssecurity, user_agent)
         VALUES (1, ?, ?, ?, ?)",
    )
    .bind::<Text, _>(session.user_id())
    .bind::<Text, _>(session.service_token())
    .bind::<Text, _>(session.ssecurity())
    .bind::<Text, _>(session.user_agent())
    .execute(db)?;
    let ha = &record.ha;
    sql_query("INSERT INTO xiaomi_ha_client (id, client_uuid, stopped) VALUES (1, ?, ?)")
        .bind::<Text, _>(&ha.client_uuid)
        .bind::<Bool, _>(ha.stopped)
        .execute(db)?;
    let authorization = &ha.authorization;
    let tokens = &authorization.tokens;
    sql_query(
        "INSERT INTO xiaomi_ha_oauth (id, redirect_uri, access_token, refresh_token, expires_at, refresh_at)
         VALUES (1, ?, ?, ?, ?, ?)",
    )
    .bind::<Text, _>(&authorization.redirect_uri)
    .bind::<Text, _>(&tokens.access_token)
    .bind::<Text, _>(&tokens.refresh_token)
    .bind::<BigInt, _>(tokens.expires_at)
    .bind::<BigInt, _>(tokens.refresh_at)
    .execute(db)?;
    if let Some(hub) = &record.hub {
        sql_query(
            "INSERT INTO xiaomi_hub (id, virtual_did, private_key_pem, certificate_pem)
             VALUES (1, ?, ?, ?)",
        )
        .bind::<Text, _>(&hub.virtual_did)
        .bind::<Text, _>(&hub.private_key_pem)
        .bind::<Nullable<Text>, _>(hub.certificate_pem.as_deref())
        .execute(db)?;
    }
    Ok(())
}
