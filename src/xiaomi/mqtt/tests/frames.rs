use super::*;
use mqttbytes::{
    QoS,
    v5::{Packet, Publish},
};

#[test]
fn oversized_receive_buffer_is_rejected() {
    let mut frames = Frames::default();
    assert!(
        frames.push(&vec![0; MAX_FRAME_SIZE + 4096]).is_ok(),
        "the limit allows a full frame plus slack"
    );
    assert!(frames.push(&[0]).is_err());
}

#[test]
fn packet_context_reports_type_and_packet_id() {
    assert_eq!(packet_context(&Packet::PingReq), ("PINGREQ", None));
    let mut publish = Publish::new("topic", QoS::ExactlyOnce, "payload".to_string());
    publish.pkid = 7;
    assert_eq!(
        packet_context(&Packet::Publish(publish)),
        ("PUBLISH", Some(7))
    );
}

#[test]
fn fragmented_and_coalesced_frames_decode_in_order() {
    let mut publish = Publish::new("client/reply", QoS::ExactlyOnce, "payload".to_string());
    publish.pkid = 2;
    let bytes = encode_packet(&Packet::Publish(publish.clone())).unwrap();
    let mut frames = Frames::default();
    frames.push(&bytes[..3]).unwrap();
    assert!(frames.next_packet().unwrap().is_none());
    frames.push(&bytes[3..]).unwrap();
    frames.push(&[0xd0, 0]).unwrap();
    assert_eq!(
        frames.next_packet().unwrap(),
        Some(Packet::Publish(publish))
    );
    assert!(matches!(
        frames.next_packet().unwrap(),
        Some(Packet::PingResp)
    ));
    assert!(frames.next_packet().unwrap().is_none());
}

#[test]
fn invalid_flags_sizes_and_missing_mandatory_fields_are_rejected() {
    for bytes in [
        vec![0x00, 0],
        vec![0xc0, 1, 0],
        vec![0xff, 0],
        vec![0xd1, 0],
        vec![0xe0, 1, 0xff],
        vec![0x30, 0xff, 0xff, 0xff, 0x7f],
        vec![0x30, 0xff, 0xff, 0xff, 0xff, 0],
        vec![0x20, 2, 0, 0],
        vec![0x30, 2, 0, 0],
        vec![0x90, 2, 0, 1],
    ] {
        let mut frames = Frames::default();
        frames.push(&bytes).unwrap();
        assert_eq!(frames.next_packet(), Err(ProtocolError), "bytes: {bytes:?}");
    }
}

#[test]
fn reason_only_packets_decode_segmented_and_coalesced() {
    for (bytes, reason) in [
        (vec![0xe0, 0], 0),
        (vec![0xe0, 1, 0x87], 0x87),
        (vec![0x40, 3, 0, 1, 0x87], 0x87),
        (vec![0x50, 3, 0, 1, 0x87], 0x87),
        (vec![0x62, 3, 0, 1, 0x92], 0x92),
        (vec![0x70, 3, 0, 1, 0x92], 0x92),
    ] {
        let mut frames = Frames::default();
        let split = bytes.len() - 1;
        frames.push(&bytes[..split]).unwrap();
        assert!(frames.next_packet().unwrap().is_none());
        frames.push(&bytes[split..]).unwrap();
        frames.push(&[0xd0, 0]).unwrap();
        let actual = match frames.next_packet().unwrap().unwrap() {
            Packet::Disconnect(packet) => packet.reason_code as u8,
            Packet::PubAck(packet) => packet.reason as u8,
            Packet::PubRec(packet) => packet.reason as u8,
            Packet::PubRel(packet) => packet.reason as u8,
            Packet::PubComp(packet) => packet.reason as u8,
            other => panic!("unexpected packet {other:?}"),
        };
        assert_eq!(actual, reason);
        assert!(matches!(
            frames.next_packet().unwrap(),
            Some(Packet::PingResp)
        ));
        assert!(frames.next_packet().unwrap().is_none());
    }
}
