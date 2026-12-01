use super::{Advertisement, Bridge};
use crate::{
    matter::tests::support::{NoLabels, single_entry, test_device},
    storage::Store,
};
use futures_lite::future::{block_on, poll_once};
use rs_matter::persist::KvBlobStore;
use std::net::UdpSocket;

#[test]
fn rebuilt_sockets_keep_the_advertised_dynamic_port_and_release_it_on_drop() {
    let mut advertisement = Advertisement::new(0);
    let first = advertisement.bind().unwrap();
    let address = first.get_ref().local_addr().unwrap();
    assert_ne!(address.port(), 0);
    assert!(UdpSocket::bind(address).is_err());
    drop(first);

    let second = advertisement.bind().unwrap();
    assert_eq!(second.get_ref().local_addr().unwrap(), address);
    drop(second);
    // Retaining advertisements does not retain the previous instance's socket.
    let released = UdpSocket::bind(address).unwrap();
    drop(released);
    let third = advertisement.bind().unwrap();
    assert_eq!(third.get_ref().local_addr().unwrap(), address);
}

#[test]
fn cancelled_run_keeps_a_recorded_storage_failure() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(dir.path()).unwrap();
            let identity = store.load_identity().unwrap();
            let (device, _receiver) = test_device();
            let bridge = Bridge::new(&store, &identity, std::rc::Rc::new(NoLabels));
            let mut advertisement = Advertisement::new(0);
            let mut running = Box::pin(bridge.run_with_advertisement(
                crate::matter::MatterConfiguration {
                    entries: vec![single_entry(&device)],
                    root_version: 1,
                },
                &mut advertisement,
                |_| Ok(()),
            ));
            assert!(block_on(poll_once(running.as_mut())).is_none());
            let mut callback_store = bridge.store.clone();
            let db = rusqlite::Connection::open(store.path()).unwrap();
            db.execute("ALTER TABLE blobs RENAME TO unavailable_blobs", [])
                .unwrap();
            assert!(callback_store.store(1, b"value", &mut []).is_err());
            drop(callback_store);

            drop(running);
            block_on(advertisement.stop());
            let error = bridge.check_failure().unwrap_err();
            assert_eq!(error.path(), store.path());
            assert_eq!(error.operation(), "write Matter data for key 1");
        })
        .unwrap()
        .join()
        .unwrap();
}

impl Bridge<'_> {
    pub(crate) fn persistence_write_for_test(&self, key: u16) -> impl FnOnce() + use<> {
        let mut callback = self.store.clone();
        move || {
            assert!(callback.store(key, b"data", &mut []).is_err());
        }
    }
}
