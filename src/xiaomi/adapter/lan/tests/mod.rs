#[test]
fn direct_property_batches_correlate_results_and_preserve_each_rejection() {
    use crate::xiaomi::lan::{Token, tests::support::FakeDevice};
    use crate::xiaomi::{
        capability::PropertyBinding,
        lan::{Client, Failure},
    };
    use futures_lite::future::block_on;
    use serde_json::json;
    use std::sync::atomic::Ordering;

    let token = Token::parse("00112233445566778899aabbccddeeff").unwrap();
    let peer = FakeDevice::new(token.clone(), token.clone());
    peer.reverse_write_results.store(true, Ordering::Relaxed);
    peer.write_codes.lock().unwrap().insert((2, 4), -4004);
    let client = Client::new(656878122, peer.address, token, crate::xiaomi::lan::TIMEOUT);
    let properties = [
        (PropertyBinding { siid: 2, piid: 1 }, json!(true)),
        (PropertyBinding { siid: 2, piid: 4 }, json!(true)),
    ];
    let result = block_on(super::set_properties(
        &client,
        "656878122",
        &properties,
        || true,
        || {},
    ))
    .unwrap();
    assert!(!result.protocol_error);
    assert_eq!(result.items[0], Ok(()));
    assert!(matches!(result.items[1], Err(ref error) if error.failure == Failure::Rejected(-4004)));
    peer.omit_write_result.store(true, Ordering::Relaxed);
    let incomplete = block_on(super::set_properties(
        &client,
        "656878122",
        &properties,
        || true,
        || {},
    ))
    .unwrap();
    assert!(incomplete.protocol_error);
    assert!(
        matches!(&incomplete.items[0], Err(error) if error.failure == Failure::InvalidResponse)
    );
    assert!(
        matches!(&incomplete.items[1], Err(error) if error.failure == Failure::Rejected(-4004))
    );
}
