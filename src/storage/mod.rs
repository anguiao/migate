mod configuration;
mod device;
mod directory;
mod error;
mod identity;
mod lan;
mod lock;
mod matter;
mod row;
mod schema;
mod store;
mod xiaomi;

pub use device::DeviceStore;
pub use error::StorageError;
pub use identity::Identity;
pub(crate) use lan::LanRecord;
pub use lock::InstanceLock;
pub(crate) use lock::SOCKET_FILE_NAME;
pub use matter::MatterStore;
pub use store::Store;
pub use xiaomi::{
    AccountRecovery, HaAuthorization, HaClient, HubIdentity, RecoveryStop, TokenSet, XiaomiRecord,
    XiaomiStore,
};

#[cfg(test)]
pub(crate) mod tests;
