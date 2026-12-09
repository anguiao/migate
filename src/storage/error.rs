use diesel::result::{DatabaseErrorKind, Error as QueryError};
use std::{
    error::Error,
    fmt,
    path::{Path, PathBuf},
    rc::Rc,
};

/// A failure while accessing or restoring stored data.
#[derive(Clone, Debug)]
pub struct StorageError(Rc<Details>);

#[derive(Debug)]
struct Details {
    path: PathBuf,
    operation: String,
    source: Box<dyn Error>,
}

impl StorageError {
    pub(crate) fn new(
        path: &Path,
        operation: impl Into<String>,
        source: impl Into<Box<dyn Error>>,
    ) -> Self {
        Self(Rc::new(Details {
            path: path.into(),
            operation: operation.into(),
            source: source.into(),
        }))
    }

    pub(super) fn database(path: &Path, operation: impl Into<String>, source: QueryError) -> Self {
        Self::new(path, operation, DatabaseFailure::from(source))
    }

    pub fn path(&self) -> &Path {
        &self.0.path
    }

    pub fn operation(&self) -> &str {
        &self.0.operation
    }
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Failed to {} ({}): {}",
            self.operation(),
            self.path().display(),
            self.0.source
        )
    }
}

impl Error for StorageError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.0.source.as_ref())
    }
}

/// Database and deserialization errors can include sensitive values.
#[derive(Debug)]
enum DatabaseFailure {
    ForeignKey,
    Constraint,
    InvalidRecord,
    MissingRecord,
    Transaction,
    Statement,
}

impl From<QueryError> for DatabaseFailure {
    fn from(error: QueryError) -> Self {
        match error {
            QueryError::DatabaseError(DatabaseErrorKind::ForeignKeyViolation, _) => {
                Self::ForeignKey
            }
            QueryError::DatabaseError(
                DatabaseErrorKind::UniqueViolation
                | DatabaseErrorKind::CheckViolation
                | DatabaseErrorKind::NotNullViolation,
                _,
            ) => Self::Constraint,
            QueryError::DeserializationError(_) | QueryError::SerializationError(_) => {
                Self::InvalidRecord
            }
            QueryError::NotFound => Self::MissingRecord,
            QueryError::RollbackErrorOnCommit { .. }
            | QueryError::RollbackTransaction
            | QueryError::AlreadyInTransaction
            | QueryError::NotInTransaction
            | QueryError::BrokenTransactionManager => Self::Transaction,
            _ => Self::Statement,
        }
    }
}

impl fmt::Display for DatabaseFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ForeignKey => "SQLite foreign key constraint failed",
            Self::Constraint => "SQLite constraint failed",
            Self::InvalidRecord => "Invalid SQLite record",
            Self::MissingRecord => "SQLite record is missing",
            Self::Transaction => "SQLite transaction failed",
            Self::Statement => "SQLite statement failed",
        })
    }
}

impl Error for DatabaseFailure {}
