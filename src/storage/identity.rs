use super::schema::identity;
use diesel::{
    prelude::*,
    result::{Error, QueryResult},
    sqlite::SqliteConnection,
};
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Identity {
    pub bridge_id: String,
}

#[derive(Queryable, Selectable)]
#[diesel(table_name = identity)]
struct IdentityRow {
    id: i64,
    bridge_id: String,
}

pub(super) fn load(connection: &mut SqliteConnection) -> QueryResult<Identity> {
    let mut rows = identity::table
        .select(IdentityRow::as_select())
        .limit(2)
        .load(connection)?
        .into_iter();
    let IdentityRow { id, bridge_id } = rows.next().ok_or(Error::NotFound)?;
    if id != 1
        || rows.next().is_some()
        || !Uuid::parse_str(&bridge_id).is_ok_and(|uuid| uuid.simple().to_string() == bridge_id)
    {
        return Err(Error::DeserializationError(
            "Invalid bridge identity".into(),
        ));
    }
    Ok(Identity { bridge_id })
}

pub(super) fn insert(connection: &mut SqliteConnection) -> QueryResult<()> {
    diesel::insert_into(identity::table)
        .values((
            identity::id.eq(1),
            identity::bridge_id.eq(Uuid::new_v4().simple().to_string()),
        ))
        .execute(connection)
        .map(|_| ())
}
