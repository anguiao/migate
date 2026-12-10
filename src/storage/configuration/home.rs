use super::{expect_one, invalid_record};
use crate::{
    configuration::{CommittedConfiguration, Scope},
    storage::schema::home_configuration as home,
};
use diesel::{
    prelude::*,
    result::{Error, QueryResult},
};

#[derive(Queryable, Selectable)]
#[diesel(table_name = home)]
struct HomeRow {
    id: i64,
    uid: Option<String>,
    home_id: Option<String>,
    waiting_for_home: i64,
    root_version: i64,
    max_endpoint: i64,
    settings_json: String,
}

pub(super) fn load(db: &mut SqliteConnection) -> QueryResult<CommittedConfiguration> {
    let mut rows = home::table
        .select(HomeRow::as_select())
        .limit(2)
        .load(db)?
        .into_iter();
    let row = rows.next().ok_or(Error::NotFound)?;
    if row.id != 1 || rows.next().is_some() {
        return Err(invalid_record("Invalid home configuration"));
    }
    let mut configuration: CommittedConfiguration = serde_json::from_str(&row.settings_json)
        .map_err(|error| Error::DeserializationError(error.into()))?;
    configuration.waiting_for_home = match row.waiting_for_home {
        0 => false,
        1 => true,
        _ => return Err(invalid_record("Invalid home matching flag")),
    };
    configuration.scope = match (row.uid, row.home_id) {
        (Some(uid), Some(home_id)) => Some(Scope { uid, home_id }),
        (None, None) if !configuration.waiting_for_home => None,
        _ => return Err(invalid_record("Incomplete home scope")),
    };
    configuration.root_version = row
        .root_version
        .try_into()
        .map_err(|_| invalid_record("Invalid root version"))?;
    configuration.max_endpoint = row
        .max_endpoint
        .try_into()
        .map_err(|_| invalid_record("Invalid maximum endpoint"))?;
    Ok(configuration)
}

pub(super) fn save(db: &mut SqliteConnection, config: &CommittedConfiguration) -> QueryResult<()> {
    let settings =
        serde_json::to_string(config).map_err(|error| Error::SerializationError(error.into()))?;
    let scope = config.scope.as_ref();
    diesel::update(home::table.find(1))
        .set((
            home::uid.eq(scope.map(|s| &s.uid)),
            home::home_id.eq(scope.map(|s| &s.home_id)),
            home::waiting_for_home.eq(i64::from(config.waiting_for_home)),
            home::root_version.eq(i64::from(config.root_version)),
            home::max_endpoint.eq(i64::from(config.max_endpoint)),
            home::settings_json.eq(settings),
        ))
        .execute(db)
        .and_then(expect_one)
}
