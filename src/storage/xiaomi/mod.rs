use super::{
    StorageError, Store, lan,
    schema::{
        home_configuration, xiaomi_account, xiaomi_account_recovery, xiaomi_ha_client,
        xiaomi_ha_oauth, xiaomi_hub, xiaomi_mijia_session,
    },
};
use crate::xiaomi::{
    auth::{AccountClientIdentity, AccountCredentials, HaRefreshes},
    cloud::validate_saved_redirect_uri,
    mijia::MijiaSession,
};
use diesel::{
    dsl::exists,
    prelude::*,
    result::{Error as QueryError, QueryResult},
    sqlite::SqliteConnection,
};
use std::{error::Error as StdError, fmt, path::Path};
use uuid::Uuid;

#[derive(Clone, Eq, PartialEq)]
pub struct TokenSet {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: i64,
    pub refresh_at: i64,
}

impl fmt::Debug for TokenSet {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TokenSet")
            .field("access_token", &"[REDACTED]")
            .field("refresh_token", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .field("refresh_at", &self.refresh_at)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecoveryStop {
    Rejected,
    VerificationRequired,
}

impl RecoveryStop {
    fn as_str(self) -> &'static str {
        match self {
            Self::Rejected => "rejected",
            Self::VerificationRequired => "verification_required",
        }
    }

    fn parse(value: &str) -> Result<Self, InvalidCredentials> {
        match value {
            "rejected" => Ok(Self::Rejected),
            "verification_required" => Ok(Self::VerificationRequired),
            _ => Err(InvalidCredentials),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountRecovery {
    pub credentials: AccountCredentials,
    pub stop: Option<RecoveryStop>,
}

#[derive(Clone, Eq, PartialEq)]
pub struct HaAuthorization {
    pub redirect_uri: String,
    pub tokens: TokenSet,
}

impl fmt::Debug for HaAuthorization {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HaAuthorization")
            .field("redirect_uri", &"[REDACTED]")
            .field("tokens", &self.tokens)
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HaClient {
    pub client_uuid: String,
    pub authorization: HaAuthorization,
    pub stopped: bool,
}

#[derive(Clone, Eq, PartialEq)]
pub struct HubIdentity {
    pub virtual_did: String,
    pub private_key_pem: String,
    pub certificate_pem: Option<String>,
}

impl fmt::Debug for HubIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HubIdentity")
            .field("virtual_did", &self.virtual_did)
            .field("private_key_pem", &"[REDACTED]")
            .field(
                "certificate_pem",
                &self.certificate_pem.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XiaomiRecord {
    pub uid: String,
    pub region: String,
    pub recovery: AccountRecovery,
    pub mijia: MijiaSession,
    pub ha: HaClient,
    pub hub: Option<HubIdentity>,
}

impl XiaomiRecord {
    pub fn ha_authorization(&self) -> Option<&HaAuthorization> {
        (!self.ha.stopped).then_some(&self.ha.authorization)
    }
}

/// Process-local identities for asynchronous operations using saved credentials.
#[derive(Clone, Default)]
pub(crate) struct CredentialSnapshot {
    pub(crate) record: Option<XiaomiRecord>,
    pub(crate) login_generation: u64,
    pub(crate) mijia_generation: u64,
    pub(crate) ha_generation: u64,
}

impl CredentialSnapshot {
    fn replace_login(&mut self, record: Option<XiaomiRecord>) {
        self.record = record;
        self.login_generation = self.login_generation.wrapping_add(1);
        self.mijia_generation = self.mijia_generation.wrapping_add(1);
        self.ha_generation = self.ha_generation.wrapping_add(1);
    }

    pub(crate) fn mijia_generation(&self) -> Option<u64> {
        self.record.as_ref().map(|_| self.mijia_generation)
    }

    pub(crate) fn ha_generation(&self) -> Option<u64> {
        self.record.as_ref()?.ha_authorization()?;
        Some(self.ha_generation)
    }
}

#[derive(Clone)]
pub struct XiaomiStore {
    store: Store,
}

impl XiaomiStore {
    pub(super) fn new(store: Store) -> Self {
        Self { store }
    }

    pub fn path(&self) -> &Path {
        self.store.path()
    }

    pub fn load(&self) -> Result<Option<XiaomiRecord>, StorageError> {
        let result = self.store.connection().transaction(load_record);
        result.map_err(|error| match error {
            LoadError::Database(error) => {
                self.store.database_error("load Xiaomi credentials", error)
            }
            LoadError::Invalid => StorageError::new(
                self.path(),
                "validate Xiaomi credentials",
                InvalidCredentials,
            ),
        })
    }

    /// Initialize the runtime snapshot at the storage boundary once per Store.
    pub(crate) fn snapshot(&self) -> Result<CredentialSnapshot, StorageError> {
        if self.store.xiaomi_state().borrow().is_none() {
            let record = self.load()?;
            *self.store.xiaomi_state().borrow_mut() = Some(CredentialSnapshot {
                record,
                ..Default::default()
            });
        }
        Ok(self.current_snapshot())
    }

    pub(crate) fn current_snapshot(&self) -> CredentialSnapshot {
        self.store
            .xiaomi_state()
            .borrow()
            .as_ref()
            .expect("credentials initialized")
            .clone()
    }

    pub(crate) fn ha_refreshes(&self) -> &HaRefreshes {
        self.store.ha_refreshes()
    }

    pub(crate) fn current_mijia(&self, uid: &str, generation: u64) -> bool {
        self.store
            .xiaomi_state()
            .borrow()
            .as_ref()
            .is_some_and(|state| {
                state.mijia_generation() == Some(generation)
                    && state
                        .record
                        .as_ref()
                        .is_some_and(|record| record.uid == uid)
            })
    }

    pub(crate) fn current_ha(&self, uid: &str, generation: u64) -> bool {
        self.store
            .xiaomi_state()
            .borrow()
            .as_ref()
            .is_some_and(|state| {
                state.ha_generation() == Some(generation)
                    && state
                        .record
                        .as_ref()
                        .is_some_and(|record| record.uid == uid)
            })
    }

    /// Commit all credentials obtained during one login while preserving the
    /// existing hub identity. This is the only maintenance operation that
    /// clears both durable stop flags.
    /// The login flow has already verified the account and retained the client UUID.
    pub(crate) fn commit_login(
        &self,
        credentials: &AccountCredentials,
        session: &MijiaSession,
        client_uuid: &str,
        authorization: &HaAuthorization,
    ) -> Result<(), StorageError> {
        let candidate = XiaomiRecord {
            uid: credentials.user_id().to_owned(),
            region: "cn".into(),
            recovery: AccountRecovery {
                credentials: credentials.clone(),
                stop: None,
            },
            mijia: session.clone(),
            ha: HaClient {
                client_uuid: client_uuid.to_owned(),
                authorization: authorization.clone(),
                stopped: false,
            },
            hub: None,
        };
        self.validate(&candidate)?;
        self.store
            .connection()
            .transaction(|db| {
                diesel::insert_into(xiaomi_account::table)
                    .values((
                        xiaomi_account::id.eq(1),
                        xiaomi_account::uid.eq(&candidate.uid),
                        xiaomi_account::region.eq(&candidate.region),
                    ))
                    .on_conflict(xiaomi_account::id)
                    .do_nothing()
                    .execute(db)?;
                write_recovery(db, credentials, None)?;
                write_session(db, session)?;
                write_ha(db, &candidate.ha)
            })
            .map_err(|error| self.store.database_error("commit Xiaomi login", error))?;
        if let Some(state) = self.store.xiaomi_state().borrow_mut().as_mut() {
            let mut candidate = candidate;
            candidate.hub = state.record.as_ref().and_then(|record| record.hub.clone());
            state.replace_login(Some(candidate));
        }
        Ok(())
    }

    pub(crate) fn update_recovery(
        &self,
        credentials: &AccountCredentials,
        session: &MijiaSession,
    ) -> Result<(), StorageError> {
        if credentials.user_id() != session.user_id() {
            return Err(StorageError::new(
                self.path(),
                "validate Xiaomi recovery",
                InvalidCredentials,
            ));
        }
        self.store
            .connection()
            .transaction(|db| {
                write_recovery(db, credentials, None)?;
                write_session(db, session)
            })
            .map_err(|error| self.store.database_error("update Xiaomi recovery", error))?;
        if let Some(state) = self.store.xiaomi_state().borrow_mut().as_mut() {
            let record = state.record.as_mut().expect("initialized account");
            record.recovery = AccountRecovery {
                credentials: credentials.clone(),
                stop: None,
            };
            record.mijia = session.clone();
            state.mijia_generation = state.mijia_generation.wrapping_add(1);
        }
        Ok(())
    }

    pub(crate) fn stop_recovery(&self, stop: RecoveryStop) -> Result<(), StorageError> {
        diesel::update(xiaomi_account_recovery::table.find(1))
            .set(xiaomi_account_recovery::stopped.eq(Some(stop.as_str())))
            .execute(&mut *self.store.connection())
            .map_err(|error| self.store.database_error("stop Xiaomi recovery", error))?;
        if let Some(state) = self.store.xiaomi_state().borrow_mut().as_mut() {
            state
                .record
                .as_mut()
                .expect("initialized account")
                .recovery
                .stop = Some(stop);
        }
        Ok(())
    }

    pub(crate) fn stop_ha_refresh(&self) -> Result<(), StorageError> {
        diesel::update(xiaomi_ha_client::table.find(1))
            .set(xiaomi_ha_client::stopped.eq(true))
            .execute(&mut *self.store.connection())
            .map_err(|error| self.store.database_error("stop HA refresh", error))?;
        if let Some(state) = self.store.xiaomi_state().borrow_mut().as_mut() {
            state
                .record
                .as_mut()
                .expect("initialized account")
                .ha
                .stopped = true;
        }
        Ok(())
    }

    pub(crate) fn update_tokens(&self, tokens: &TokenSet) -> Result<(), StorageError> {
        validate_tokens(tokens)
            .map_err(|error| StorageError::new(self.path(), "validate Xiaomi tokens", error))?;
        diesel::update(xiaomi_ha_oauth::table.find(1))
            .set((
                xiaomi_ha_oauth::access_token.eq(&tokens.access_token),
                xiaomi_ha_oauth::refresh_token.eq(&tokens.refresh_token),
                xiaomi_ha_oauth::expires_at.eq(tokens.expires_at),
                xiaomi_ha_oauth::refresh_at.eq(tokens.refresh_at),
            ))
            .execute(&mut *self.store.connection())
            .map_err(|error| self.store.database_error("update Xiaomi tokens", error))?;
        if let Some(state) = self.store.xiaomi_state().borrow_mut().as_mut() {
            state
                .record
                .as_mut()
                .expect("initialized account")
                .ha
                .authorization
                .tokens = tokens.clone();
            state.ha_generation = state.ha_generation.wrapping_add(1);
        }
        Ok(())
    }

    pub(crate) fn create_hub(&self, hub: &HubIdentity) -> Result<(), StorageError> {
        validate_hub(hub).map_err(|error| {
            StorageError::new(self.path(), "validate Xiaomi hub identity", error)
        })?;
        insert_hub(&mut self.store.connection(), hub).map_err(|error| {
            self.store
                .database_error("create Xiaomi hub identity", error)
        })?;
        if let Some(state) = self.store.xiaomi_state().borrow_mut().as_mut() {
            state.record.as_mut().expect("initialized account").hub = Some(hub.clone());
        }
        Ok(())
    }

    pub(crate) fn update_certificate(&self, certificate_pem: &str) -> Result<(), StorageError> {
        validate_pem(certificate_pem).map_err(|error| {
            StorageError::new(self.path(), "validate Xiaomi certificate", error)
        })?;
        diesel::update(xiaomi_hub::table.find(1))
            .set(xiaomi_hub::certificate_pem.eq(Some(certificate_pem)))
            .execute(&mut *self.store.connection())
            .map_err(|error| {
                self.store
                    .database_error("update Xiaomi certificate", error)
            })?;
        if let Some(state) = self.store.xiaomi_state().borrow_mut().as_mut() {
            state
                .record
                .as_mut()
                .expect("initialized account")
                .hub
                .as_mut()
                .expect("hub identity")
                .certificate_pem = Some(certificate_pem.to_owned());
        }
        Ok(())
    }

    pub fn logout(&self) -> Result<(), StorageError> {
        self.store
            .connection()
            .transaction(|db| {
                lan::clear(db)?;
                diesel::delete(xiaomi_account_recovery::table).execute(db)?;
                diesel::delete(xiaomi_mijia_session::table).execute(db)?;
                diesel::delete(xiaomi_ha_oauth::table).execute(db)?;
                diesel::delete(xiaomi_ha_client::table).execute(db)?;
                diesel::delete(xiaomi_hub::table).execute(db)?;
                diesel::delete(xiaomi_account::table).execute(db)?;
                diesel::update(
                    home_configuration::table
                        .find(1)
                        .filter(home_configuration::uid.is_not_null())
                        .filter(home_configuration::waiting_for_home.eq(0)),
                )
                .set(home_configuration::waiting_for_home.eq(1))
                .execute(db)?;
                Ok(())
            })
            .map_err(|error| {
                self.store
                    .database_error("delete Xiaomi credentials", error)
            })?;
        // A corrupt record may have prevented snapshot initialization.
        self.store
            .xiaomi_state()
            .borrow_mut()
            .get_or_insert_default()
            .replace_login(None);
        Ok(())
    }

    fn validate(&self, record: &XiaomiRecord) -> Result<(), StorageError> {
        validate_record(record)
            .map_err(|error| StorageError::new(self.path(), "validate Xiaomi credentials", error))
    }
}

#[derive(Queryable, Selectable)]
#[diesel(table_name = xiaomi_account)]
struct AccountRow {
    uid: String,
    region: String,
}

#[derive(Queryable, Selectable)]
#[diesel(table_name = xiaomi_account_recovery)]
struct RecoveryRow {
    user_id: String,
    c_user_id: String,
    pass_token: String,
    device_id: String,
    user_agent: String,
    stopped: Option<String>,
}

#[derive(Queryable, Selectable)]
#[diesel(table_name = xiaomi_mijia_session)]
struct SessionRow {
    user_id: String,
    service_token: String,
    ssecurity: String,
    user_agent: String,
}

#[derive(Queryable, Selectable)]
#[diesel(table_name = xiaomi_ha_client)]
struct HaClientRow {
    client_uuid: String,
    stopped: bool,
}

#[derive(Queryable, Selectable)]
#[diesel(table_name = xiaomi_ha_oauth)]
struct AuthorizationRow {
    redirect_uri: String,
    access_token: String,
    refresh_token: String,
    expires_at: i64,
    refresh_at: i64,
}

#[derive(Queryable, Selectable)]
#[diesel(table_name = xiaomi_hub)]
struct HubRow {
    virtual_did: String,
    private_key_pem: String,
    certificate_pem: Option<String>,
}

fn load_record(db: &mut SqliteConnection) -> Result<Option<XiaomiRecord>, LoadError> {
    let invalid_slot = diesel::select(
        exists(xiaomi_account::table.filter(xiaomi_account::id.ne(1)))
            .or(exists(
                xiaomi_account_recovery::table.filter(xiaomi_account_recovery::id.ne(1)),
            ))
            .or(exists(
                xiaomi_mijia_session::table.filter(xiaomi_mijia_session::id.ne(1)),
            ))
            .or(exists(
                xiaomi_ha_client::table.filter(xiaomi_ha_client::id.ne(1)),
            ))
            .or(exists(
                xiaomi_ha_oauth::table.filter(xiaomi_ha_oauth::id.ne(1)),
            ))
            .or(exists(xiaomi_hub::table.filter(xiaomi_hub::id.ne(1)))),
    )
    .get_result::<bool>(db)?;
    if invalid_slot {
        return Err(LoadError::Invalid);
    }

    let account = xiaomi_account::table
        .find(1)
        .select(AccountRow::as_select())
        .first::<AccountRow>(db)
        .optional()?;
    let recovery = xiaomi_account_recovery::table
        .find(1)
        .select(RecoveryRow::as_select())
        .first::<RecoveryRow>(db)
        .optional()?;
    let session = xiaomi_mijia_session::table
        .find(1)
        .select(SessionRow::as_select())
        .first::<SessionRow>(db)
        .optional()?;
    let client = xiaomi_ha_client::table
        .find(1)
        .select(HaClientRow::as_select())
        .first::<HaClientRow>(db)
        .optional()?;
    let authorization = xiaomi_ha_oauth::table
        .find(1)
        .select(AuthorizationRow::as_select())
        .first::<AuthorizationRow>(db)
        .optional()?;
    let hub = xiaomi_hub::table
        .find(1)
        .select(HubRow::as_select())
        .first::<HubRow>(db)
        .optional()?;
    let Some(AccountRow { uid, region }) = account else {
        if recovery.is_some()
            || session.is_some()
            || client.is_some()
            || authorization.is_some()
            || hub.is_some()
        {
            return Err(LoadError::Invalid);
        }
        return Ok(None);
    };
    let RecoveryRow {
        user_id,
        c_user_id,
        pass_token,
        device_id,
        user_agent,
        stopped,
    } = recovery.ok_or(LoadError::Invalid)?;
    let identity =
        AccountClientIdentity::new(device_id, user_agent).map_err(|_| LoadError::Invalid)?;
    let credentials = AccountCredentials::new(user_id, c_user_id, pass_token, identity)
        .map_err(|_| LoadError::Invalid)?;
    let stop = stopped
        .as_deref()
        .map(RecoveryStop::parse)
        .transpose()
        .map_err(|_| LoadError::Invalid)?;
    let SessionRow {
        user_id,
        service_token,
        ssecurity,
        user_agent,
    } = session.ok_or(LoadError::Invalid)?;
    let mijia = MijiaSession::new(user_id, service_token, ssecurity, user_agent)
        .map_err(|_| LoadError::Invalid)?;
    let HaClientRow {
        client_uuid,
        stopped,
    } = client.ok_or(LoadError::Invalid)?;
    let AuthorizationRow {
        redirect_uri,
        access_token,
        refresh_token,
        expires_at,
        refresh_at,
    } = authorization.ok_or(LoadError::Invalid)?;

    let record = XiaomiRecord {
        uid,
        region,
        recovery: AccountRecovery { credentials, stop },
        mijia,
        ha: HaClient {
            client_uuid,
            authorization: HaAuthorization {
                redirect_uri,
                tokens: TokenSet {
                    access_token,
                    refresh_token,
                    expires_at,
                    refresh_at,
                },
            },
            stopped,
        },
        hub: hub.map(|row| HubIdentity {
            virtual_did: row.virtual_did,
            private_key_pem: row.private_key_pem,
            certificate_pem: row.certificate_pem,
        }),
    };
    validate_record(&record).map_err(|_| LoadError::Invalid)?;
    Ok(Some(record))
}

fn write_recovery(
    db: &mut SqliteConnection,
    credentials: &AccountCredentials,
    stop: Option<RecoveryStop>,
) -> QueryResult<()> {
    use self::xiaomi_account_recovery::dsl::*;
    let values = (
        user_id.eq(credentials.user_id()),
        c_user_id.eq(credentials.c_user_id()),
        pass_token.eq(credentials.pass_token()),
        device_id.eq(credentials.identity().device_id()),
        user_agent.eq(credentials.identity().user_agent()),
        stopped.eq(stop.map(RecoveryStop::as_str)),
    );
    diesel::insert_into(xiaomi_account_recovery)
        .values((id.eq(1), values))
        .on_conflict(id)
        .do_update()
        .set(values)
        .execute(db)?;
    Ok(())
}

fn write_session(db: &mut SqliteConnection, session: &MijiaSession) -> QueryResult<()> {
    use self::xiaomi_mijia_session::dsl::*;
    let values = (
        user_id.eq(session.user_id()),
        service_token.eq(session.service_token()),
        ssecurity.eq(session.ssecurity()),
        user_agent.eq(session.user_agent()),
    );
    diesel::insert_into(xiaomi_mijia_session)
        .values((id.eq(1), values))
        .on_conflict(id)
        .do_update()
        .set(values)
        .execute(db)?;
    Ok(())
}

fn write_ha(db: &mut SqliteConnection, ha: &HaClient) -> QueryResult<()> {
    use xiaomi_ha_client as client;
    use xiaomi_ha_oauth as oauth;

    let client_values = (
        client::client_uuid.eq(ha.client_uuid.as_str()),
        client::stopped.eq(ha.stopped),
    );
    diesel::insert_into(client::table)
        .values((client::id.eq(1), client_values))
        .on_conflict(client::id)
        .do_update()
        .set(client_values)
        .execute(db)?;

    let authorization = &ha.authorization;
    let tokens = &authorization.tokens;
    let authorization_values = (
        oauth::redirect_uri.eq(authorization.redirect_uri.as_str()),
        oauth::access_token.eq(tokens.access_token.as_str()),
        oauth::refresh_token.eq(tokens.refresh_token.as_str()),
        oauth::expires_at.eq(tokens.expires_at),
        oauth::refresh_at.eq(tokens.refresh_at),
    );
    diesel::insert_into(oauth::table)
        .values((oauth::id.eq(1), authorization_values))
        .on_conflict(oauth::id)
        .do_update()
        .set(authorization_values)
        .execute(db)?;
    Ok(())
}

fn insert_hub(db: &mut SqliteConnection, hub: &HubIdentity) -> QueryResult<()> {
    diesel::insert_into(xiaomi_hub::table)
        .values((
            xiaomi_hub::id.eq(1),
            xiaomi_hub::virtual_did.eq(&hub.virtual_did),
            xiaomi_hub::private_key_pem.eq(&hub.private_key_pem),
            xiaomi_hub::certificate_pem.eq(hub.certificate_pem.as_deref()),
        ))
        .execute(db)?;
    Ok(())
}

#[derive(Debug)]
struct InvalidCredentials;
impl fmt::Display for InvalidCredentials {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Stored Xiaomi credentials are invalid")
    }
}
impl StdError for InvalidCredentials {}

impl StorageError {
    pub(crate) fn is_invalid_xiaomi_credentials(&self) -> bool {
        self.source()
            .is_some_and(|source| source.is::<InvalidCredentials>())
    }
}

enum LoadError {
    Database(QueryError),
    Invalid,
}
impl From<QueryError> for LoadError {
    fn from(error: QueryError) -> Self {
        Self::Database(error)
    }
}

fn validate_record(record: &XiaomiRecord) -> Result<(), InvalidCredentials> {
    validate_text(&record.uid)?;
    if record.region != "cn" {
        return Err(InvalidCredentials);
    }
    if record.recovery.credentials.user_id() != record.uid || record.mijia.user_id() != record.uid {
        return Err(InvalidCredentials);
    }
    validate_uuid(&record.ha.client_uuid)?;
    validate_saved_redirect_uri(&record.ha.authorization.redirect_uri)
        .map_err(|_| InvalidCredentials)?;
    validate_tokens(&record.ha.authorization.tokens)?;
    if let Some(hub) = &record.hub {
        validate_hub(hub)?;
    }
    Ok(())
}

fn validate_hub(hub: &HubIdentity) -> Result<(), InvalidCredentials> {
    validate_virtual_did(&hub.virtual_did)?;
    validate_pem(&hub.private_key_pem)?;
    if let Some(cert) = &hub.certificate_pem {
        validate_pem(cert)?;
    }
    Ok(())
}
fn validate_tokens(tokens: &TokenSet) -> Result<(), InvalidCredentials> {
    validate_text(&tokens.access_token)?;
    validate_text(&tokens.refresh_token)?;
    if tokens.access_token.chars().any(char::is_whitespace)
        || tokens.refresh_token.chars().any(char::is_whitespace)
    {
        return Err(InvalidCredentials);
    }
    if tokens.refresh_at <= 0 || tokens.expires_at <= 0 || tokens.refresh_at > tokens.expires_at {
        return Err(InvalidCredentials);
    }
    Ok(())
}
fn validate_uuid(value: &str) -> Result<(), InvalidCredentials> {
    let uuid = Uuid::parse_str(value).map_err(|_| InvalidCredentials)?;
    if uuid.hyphenated().to_string() == value {
        Ok(())
    } else {
        Err(InvalidCredentials)
    }
}
fn validate_virtual_did(value: &str) -> Result<(), InvalidCredentials> {
    let did = value.parse::<u64>().map_err(|_| InvalidCredentials)?;
    if did.to_string() == value {
        Ok(())
    } else {
        Err(InvalidCredentials)
    }
}
fn validate_text(value: &str) -> Result<(), InvalidCredentials> {
    if value.is_empty() || value.chars().any(char::is_control) {
        Err(InvalidCredentials)
    } else {
        Ok(())
    }
}
fn validate_pem(value: &str) -> Result<(), InvalidCredentials> {
    if value.is_empty() {
        Err(InvalidCredentials)
    } else {
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests;
