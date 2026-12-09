use diesel::{
    deserialize::{self, FromSql, FromSqlRow},
    sql_types::Binary,
    sqlite::{Sqlite, SqliteType, SqliteValue},
};

/// Read a BLOB without SQLite's implicit conversion from other storage classes.
#[derive(FromSqlRow)]
pub(super) struct Blob(pub(super) Vec<u8>);

impl FromSql<Binary, Sqlite> for Blob {
    fn from_sql(mut value: SqliteValue<'_, '_, '_>) -> deserialize::Result<Self> {
        if value.value_type() != Some(SqliteType::Binary) {
            return Err("Expected SQLite BLOB".into());
        }
        Ok(Self(value.read_blob().to_vec()))
    }
}
