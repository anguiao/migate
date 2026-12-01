use super::super::{CentralError, wire};
use serde_json::json;

fn manual_mips_fields(fields: &[(u8, &[u8])]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (tag, value) in fields {
        bytes.extend_from_slice(&(value.len() as u32).to_le_bytes());
        bytes.push(*tag);
        bytes.extend_from_slice(value);
    }
    bytes
}

#[test]
fn tlv_encodes_gateway_fields_with_and_without_a_reply_topic() {
    let payload = json!({"value":true});
    for reply in [Some("client/reply"), None] {
        let id = 7u32.to_le_bytes();
        let mut fields = vec![(0, id.as_slice()), (3, b"local\0".as_slice())];
        if reply.is_some() {
            fields.push((1, b"client/reply\0"));
        }
        fields.push((2, b"{\"value\":true}\0"));
        let encoded = wire::encode_mips(7, reply, &payload);
        assert_eq!(encoded, manual_mips_fields(&fields));
        let message = wire::decode_mips(&encoded).unwrap();
        assert_eq!(message.id, 7);
        assert_eq!(message.payload, payload);
    }
}

#[test]
fn mips_string_fields_accept_optional_trailing_nul() {
    for from in [b"gateway".as_slice(), b"gateway\0".as_slice()] {
        for reply_topic in [b"client/reply".as_slice(), b"client/reply\0".as_slice()] {
            for payload in [
                b"{\"result\":[]}".as_slice(),
                b"{\"result\":[]}\0".as_slice(),
            ] {
                let bytes = manual_mips_fields(&[
                    (0, &7u32.to_le_bytes()),
                    (3, from),
                    (1, reply_topic),
                    (2, payload),
                ]);
                let message = wire::decode_mips(&bytes).unwrap();
                assert_eq!(message.id, 7);
                assert_eq!(message.payload, json!({"result":[]}));
            }
        }
    }
}

#[test]
fn mips_string_fields_reject_embedded_nul_and_invalid_utf8() {
    for tag in [3, 1, 2] {
        for invalid in [
            b"bad\0value".as_slice(),
            b"bad\0value\0".as_slice(),
            b"{}\0\0".as_slice(),
            b"\xff".as_slice(),
            b"\xff\0".as_slice(),
        ] {
            let mut fields = [
                (0, [7, 0, 0, 0].as_slice()),
                (3, b"gateway".as_slice()),
                (1, b"client/reply".as_slice()),
                (2, b"{\"result\":[]}".as_slice()),
            ];
            fields.iter_mut().find(|field| field.0 == tag).unwrap().1 = invalid;
            assert_eq!(
                wire::decode_mips(&manual_mips_fields(&fields)).unwrap_err(),
                CentralError::Protocol
            );
        }
    }
}

#[test]
fn mips_payload_rejects_invalid_json() {
    for payload in [b"{\"result\":".as_slice(), b"{\"result\":\0".as_slice()] {
        let bytes = manual_mips_fields(&[(0, &7u32.to_le_bytes()), (2, payload)]);
        assert_eq!(
            wire::decode_mips(&bytes).unwrap_err(),
            CentralError::Protocol
        );
    }
}

#[test]
fn mips_rejects_truncated_field_lengths() {
    let bytes = manual_mips_fields(&[
        (0, &7u32.to_le_bytes()),
        (3, b"gateway"),
        (1, b"client/reply\0"),
        (2, b"{\"result\":[]}"),
    ]);
    for length in 0..bytes.len() {
        assert_eq!(
            wire::decode_mips(&bytes[..length]).unwrap_err(),
            CentralError::Protocol
        );
    }
}

#[test]
fn malformed_tlv_errors_do_not_disclose_payloads() {
    for payload in [b"private payload".as_slice(), b"private payload\xff"] {
        let bytes = manual_mips_fields(&[(0, &7u32.to_le_bytes()), (2, payload)]);
        let error = wire::decode_mips(&bytes).unwrap_err();
        assert_eq!(error, CentralError::Protocol);
        assert!(!format!("{error:?} {error}").contains("private payload"));
    }
}

#[test]
fn mips_rejects_each_duplicate_known_field() {
    let id = 1u32.to_le_bytes();
    let fields = [(0, id.as_slice()), (3, b"local"), (1, b"reply"), (2, b"{}")];
    for duplicate in fields {
        let mut bytes = manual_mips_fields(&fields);
        bytes.extend(manual_mips_fields(&[duplicate]));
        assert_eq!(
            wire::decode_mips(&bytes).unwrap_err(),
            CentralError::Protocol
        );
    }
}
