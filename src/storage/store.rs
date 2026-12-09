use super::directory::{prepare_directory, private_permissions};
use super::{
    StorageError,
    device::DeviceStore,
    identity::{self, Identity},
    lan::LanStore,
    lock,
    matter::MatterStore,
    schema,
    xiaomi::XiaomiStore,
};
use crate::xiaomi::auth::HaRefreshes;
use diesel::{
    connection::SimpleConnection, prelude::*, result::QueryResult, sqlite::SqliteConnection,
};
use std::{
    cell::{RefCell, RefMut},
    fs,
    path::{self, Path, PathBuf},
    rc::Rc,
};
use url::Url;

/// Application storage. Clones share one connection on the local executor.
#[derive(Clone)]
pub struct Store {
    inner: Rc<Inner>,
}

struct Inner {
    path: PathBuf,
    connection: RefCell<SqliteConnection>,
    xiaomi: RefCell<Option<super::xiaomi::CredentialSnapshot>>,
    ha_refreshes: HaRefreshes,
}

impl Store {
    pub fn open(directory: impl AsRef<Path>) -> Result<Self, StorageError> {
        let directory = directory.as_ref();
        // Do not prepare (and chmod) an existing data directory before the
        // database itself is known to be a supported format.
        let directory_ready = fs::metadata(directory)
            .map(|metadata| metadata.is_dir())
            .unwrap_or(false);
        if !directory_ready {
            prepare_directory(directory)?;
        }
        let path = directory.join("state.db");
        let new = !path
            .try_exists()
            .map_err(|e| StorageError::new(&path, "locate database", e))?;
        if new {
            require_empty_directory(directory)?;
        }

        let absolute = path::absolute(&path)
            .map_err(|error| StorageError::new(&path, "resolve database path", error))?;
        let url = Url::from_file_path(absolute)
            .map_err(|()| StorageError::new(&path, "open database", "invalid SQLite file path"))?;
        let mut connection = SqliteConnection::establish(url.as_str())
            .map_err(|_| StorageError::new(&path, "open database", "SQLite connection failed"))?;
        connection
            .batch_execute("PRAGMA busy_timeout = 5000;")
            .map_err(|error| StorageError::database(&path, "configure database timeout", error))?;
        if !new {
            // Reject unsupported or damaged databases before changing
            // permissions, the journal mode or any other file state.
            schema::validate(&mut connection, &path)?;
        }
        prepare_directory(directory)?;
        private_permissions(&path, 0o600)?;
        connection
            .batch_execute(
                "PRAGMA foreign_keys = ON;
                 PRAGMA journal_mode = DELETE;
                 PRAGMA synchronous = EXTRA;",
            )
            .map_err(|e| StorageError::database(&path, "configure database", e))?;
        if new {
            initialize(&mut connection)
                .map_err(|e| StorageError::database(&path, "initialize database", e))?;
        }
        Ok(Self {
            inner: Rc::new(Inner {
                path,
                connection: RefCell::new(connection),
                xiaomi: RefCell::new(None),
                ha_refreshes: HaRefreshes::default(),
            }),
        })
    }

    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    pub fn load_identity(&self) -> Result<Identity, StorageError> {
        identity::load(&mut self.connection()).map_err(|e| self.database_error("load identity", e))
    }

    pub fn matter(&self) -> MatterStore {
        MatterStore::new(self.clone())
    }

    pub fn xiaomi(&self) -> XiaomiStore {
        XiaomiStore::new(self.clone())
    }

    pub(crate) fn lan(&self) -> LanStore {
        LanStore::new(self.clone())
    }

    pub fn devices(&self) -> DeviceStore {
        DeviceStore::new(self.clone())
    }

    pub(super) fn connection(&self) -> RefMut<'_, SqliteConnection> {
        self.inner.connection.borrow_mut()
    }

    pub(super) fn xiaomi_state(&self) -> &RefCell<Option<super::xiaomi::CredentialSnapshot>> {
        &self.inner.xiaomi
    }

    pub(super) fn ha_refreshes(&self) -> &HaRefreshes {
        &self.inner.ha_refreshes
    }

    pub(super) fn database_error(
        &self,
        operation: impl Into<String>,
        error: diesel::result::Error,
    ) -> StorageError {
        StorageError::database(self.path(), operation, error)
    }
}

fn require_empty_directory(directory: &Path) -> Result<(), StorageError> {
    use std::os::unix::fs::FileTypeExt;

    let entries = fs::read_dir(directory)
        .map_err(|e| StorageError::new(directory, "read data directory", e))?;
    for entry in entries {
        let entry = entry.map_err(|e| StorageError::new(directory, "read data directory", e))?;
        if entry.file_name() == lock::FILE_NAME {
            continue;
        }
        if entry.file_name() == lock::SOCKET_FILE_NAME
            && entry
                .file_type()
                .map_err(|e| StorageError::new(&entry.path(), "inspect management socket", e))?
                .is_socket()
        {
            continue;
        }
        return Err(StorageError::new(
            directory,
            "initialize data directory",
            "Data directory initialization is incomplete",
        ));
    }
    Ok(())
}

fn initialize(connection: &mut SqliteConnection) -> QueryResult<()> {
    connection.transaction(|connection| {
        connection.batch_execute(schema::SCHEMA)?;
        identity::insert(connection)
    })
}
