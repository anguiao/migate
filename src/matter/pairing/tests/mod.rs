use super::*;
use crate::{matter::model::basic_info, storage::Store};
use rs_matter::dm::devices::test::{TEST_DEV_ATT, TEST_DEV_COMM};

mod live;

#[test]
fn opened_window_contains_matching_manual_and_qr_passcodes() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let identity = store.load_identity().unwrap();
    let info = basic_info(&identity);
    let matter = Matter::new(&info, TEST_DEV_COMM, &TEST_DEV_ATT, 0);
    let event = opened(&matter, 900).unwrap();
    let PairingEvent::Opened {
        window_seconds,
        ref qr_payload,
        ref manual_code,
    } = event
    else {
        panic!("expected pairing information");
    };
    assert_eq!(window_seconds, 900);
    let mut buf = [0; 1024];
    let qr = QrPayload::parse(qr_payload, &mut buf).unwrap();
    let manual = QrPayload::parse_pairing_code(manual_code).unwrap();
    assert_eq!(qr.passcode(), manual.passcode());
}
