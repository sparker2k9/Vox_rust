//! Tests for framing, handshake decoding, and status JSON output.

use std::io::Cursor;

use mc_core::varint;
use mc_protocol::error::Result;
use mc_protocol::framing::{read_frame, PacketFrame, MAX_FRAME_LEN};
use mc_protocol::handshake::{Handshake, NextState};
use mc_protocol::status;

#[test]
fn frame_round_trip() {
    let frame = PacketFrame::new(0x00, b"hello world");
    let bytes = frame.to_bytes();
    // Length prefix = id varint (1 byte) + body (11 bytes) = 12.
    assert_eq!(bytes[0], 12);
    assert_eq!(bytes[1], 0x00);

    let mut cursor = Cursor::new(&bytes);
    let decoded = read_frame(&mut cursor).unwrap();
    assert_eq!(decoded, frame);
}

#[test]
fn frame_round_trip_multi_byte_varints() {
    // Ids and bodies large enough to need multi-byte varints.
    for id in [0, 1, 127, 128, 300, i32::MAX] {
        let body = vec![0xABu8; 300];
        let frame = PacketFrame::new(id, &body);
        let bytes = frame.to_bytes();
        let decoded = read_frame(&mut Cursor::new(&bytes)).unwrap();
        assert_eq!(decoded, frame);
    }
}

#[test]
fn oversized_frames_are_rejected() {
    let mut bytes = Vec::new();
    // Announce a frame larger than the cap.
    varint::write_varint(&mut bytes, MAX_FRAME_LEN + 1);
    bytes.extend_from_slice(&[0u8; 8]);
    let err = read_frame(&mut Cursor::new(&bytes)).unwrap_err();
    assert!(matches!(
        err,
        mc_protocol::error::Error::FrameTooLong { .. }
    ));
}

#[test]
fn truncated_frames_are_errors() {
    let mut bytes = Vec::new();
    varint::write_varint(&mut bytes, 100);
    bytes.extend_from_slice(&[0u8; 10]); // claims 100, provides 10
    assert!(read_frame(&mut Cursor::new(&bytes)).is_err());
}

fn handshake_wire(protocol: i32, address: &str, port: u16, next: i32) -> Vec<u8> {
    let mut out = Vec::new();
    varint::write_varint(&mut out, protocol);
    varint::write_varint(&mut out, address.len() as i32);
    out.extend_from_slice(address.as_bytes());
    out.extend_from_slice(&port.to_be_bytes());
    varint::write_varint(&mut out, next);
    out
}

#[test]
fn handshake_decode_encode_round_trip() {
    let payload = handshake_wire(999, "127.0.0.1", 25_565, 1);
    let decoded = Handshake::decode(Cursor::new(&payload)).unwrap();
    assert_eq!(
        decoded,
        Handshake {
            protocol_version: 999,
            server_address: "127.0.0.1".to_string(),
            server_port: 25_565,
            next_state: NextState::Status,
        }
    );
    assert_eq!(decoded.encode_body(), payload);

    let payload = handshake_wire(-1, "mc.example.com", 1, 2);
    let decoded = Handshake::decode(Cursor::new(&payload)).unwrap();
    assert_eq!(decoded.next_state, NextState::Login);
    assert_eq!(decoded.protocol_version, -1);
    assert_eq!(decoded.encode_body(), payload);
}

#[test]
fn handshake_rejects_bad_next_state() {
    let payload = handshake_wire(999, "a", 1, 3);
    let err = Handshake::decode(Cursor::new(&payload)).unwrap_err();
    assert!(matches!(
        err,
        mc_protocol::error::Error::InvalidNextState(3)
    ));
}

#[test]
fn handshake_rejects_oversized_address() {
    // A length prefix claiming 300 bytes, but only 3 provided.
    let mut payload = Vec::new();
    varint::write_varint(&mut payload, 999);
    varint::write_varint(&mut payload, 300);
    payload.extend_from_slice(b"abc");
    assert!(Handshake::decode(Cursor::new(&payload)).is_err());
}

#[test]
fn status_json_shape() -> Result<()> {
    let json = status::status_response_json("26.3", 777, 0, 20, "MOTD")?;
    let parsed = status::parse_status_response(&json)?;
    assert_eq!(parsed["version"]["name"], "26.3");
    assert_eq!(parsed["version"]["protocol"], 777);
    assert_eq!(parsed["players"]["online"], 0);
    assert_eq!(parsed["players"]["max"], 20);
    assert_eq!(parsed["description"]["text"], "MOTD");
    Ok(())
}

#[test]
fn status_json_is_byte_stable() {
    let a = status::status_response_json("26.3", 1, 0, 20, "x").unwrap();
    let b = status::status_response_json("26.3", 1, 0, 20, "x").unwrap();
    assert_eq!(a, b);
    // Key order matches the vanilla server's response layout.
    let keys: Vec<&str> = vec!["version", "players", "description"];
    let mut last = 0;
    for key in keys {
        let pos = a.find(key).expect("key present");
        assert!(pos > last, "key {key} out of order");
        last = pos;
    }
}
