use super::super::*;
use crate::storage::schema::xiaomi_lan;

pub(crate) trait XiaomiTestFixture {
    fn fixture_replace(&self, record: &XiaomiRecord) -> Result<(), StorageError>;
    fn fixture_update_tokens(&self, tokens: &TokenSet) -> Result<(), StorageError>;
}

impl XiaomiTestFixture for XiaomiStore {
    /// Seed an account or simulate an external credential replacement.
    fn fixture_replace(&self, record: &XiaomiRecord) -> Result<(), StorageError> {
        self.validate(record)?;
        self.store
            .connection()
            .transaction(|db| {
                diesel::delete(xiaomi_lan::table.filter(xiaomi_lan::uid.ne(&record.uid)))
                    .execute(db)?;
                let values = (
                    xiaomi_account::uid.eq(record.uid.as_str()),
                    xiaomi_account::region.eq(record.region.as_str()),
                );
                diesel::insert_into(xiaomi_account::table)
                    .values((xiaomi_account::id.eq(1), values))
                    .on_conflict(xiaomi_account::id)
                    .do_update()
                    .set(values)
                    .execute(db)?;
                diesel::delete(xiaomi_account_recovery::table).execute(db)?;
                diesel::delete(xiaomi_mijia_session::table).execute(db)?;
                diesel::delete(xiaomi_ha_oauth::table).execute(db)?;
                diesel::delete(xiaomi_ha_client::table).execute(db)?;
                diesel::delete(xiaomi_hub::table).execute(db)?;
                write_recovery(db, &record.recovery.credentials, record.recovery.stop)?;
                write_session(db, &record.mijia)?;
                write_ha(db, &record.ha)?;
                if let Some(hub) = &record.hub {
                    insert_hub(db, hub)?;
                }
                Ok(())
            })
            .map_err(|error| {
                self.store
                    .database_error("replace Xiaomi credentials", error)
            })?;
        if let Some(state) = self.store.xiaomi_state().borrow_mut().as_mut() {
            state.replace_login(Some(record.clone()));
        }
        Ok(())
    }

    fn fixture_update_tokens(&self, tokens: &TokenSet) -> Result<(), StorageError> {
        self.update_tokens(tokens)
    }
}

pub(crate) fn credentials(uid: &str) -> XiaomiRecord {
    XiaomiRecord {
        uid: uid.into(),
        region: "cn".into(),
        recovery: AccountRecovery {
            credentials: AccountCredentials::new(
                uid.into(),
                "cuser".into(),
                "pass".into(),
                AccountClientIdentity::new("device".into(), "test-agent".into()).unwrap(),
            )
            .unwrap(),
            stop: None,
        },
        mijia: MijiaSession::new(
            uid.into(),
            "service".into(),
            "c2VjdXJpdHk=".into(),
            "test-agent".into(),
        )
        .unwrap(),
        ha: HaClient {
            client_uuid: "550e8400-e29b-41d4-a716-446655440000".into(),
            authorization: HaAuthorization {
                redirect_uri:
                    "http://homeassistant.local:8123/api/webhook/0123456789abcdef0123456789abcdef"
                        .into(),
                tokens: TokenSet {
                    access_token: "access".into(),
                    refresh_token: "refresh".into(),
                    expires_at: 2_000_000_000,
                    refresh_at: 1_900_000_000,
                },
            },
            stopped: false,
        },
        hub: None,
    }
}
