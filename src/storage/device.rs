use super::Store;

/// Application storage for the committed bridge configuration.
#[derive(Clone)]
pub struct DeviceStore {
    pub(super) store: Store,
}

impl DeviceStore {
    pub(super) fn new(store: Store) -> Self {
        Self { store }
    }
}
