//! Byte-level and round-trip tests for the NBT codec.
//!
//! The byte-level fixtures below are hand-written from the format
//! definition (tag id, big-endian payload, u16-length modified-UTF-8
//! names/strings), giving an independent check of the layout.

use mc_nbt::{from_bytes_auto, Compound, Error, TagId, Value};

/// root name "test" with { byte_test: 113, string_test: "Hello world" },
/// written out byte by byte per the format definition.
const SIMPLE: &[u8] = &[
    0x0A, 0x00, 0x04, b't', b'e', b's', b't', // TAG_Compound, name "test"
    0x01, 0x00, 0x09, b'b', b'y', b't', b'e', b'_', b't', b'e', b's', b't',
    0x71, // byte_test = 113
    0x08, 0x00, 0x0B, b's', b't', b'r', b'i', b'n', b'g', b'_', b't', b'e', b's', b't', 0x00, 0x0B,
    b'H', b'e', b'l', b'l', b'o', b' ', b'w', b'o', b'r', b'l',
    b'd', // string_test = "Hello world"
    0x00, // compound end
];

/// root name "" with { list: byte list [1, 2, 3] }.
const LIST: &[u8] = &[
    0x0A, 0x00, 0x00, // TAG_Compound, empty root name
    0x09, 0x00, 0x04, b'l', b'i', b's', b't', // TAG_List "list"
    0x01, 0x00, 0x00, 0x00, 0x03, 0x01, 0x02, 0x03, // element type Byte, len 3, [1, 2, 3]
    0x00,
];

/// root name "" with { empty: empty list declared as TAG_End }.
const EMPTY_END_LIST: &[u8] = &[
    0x0A, 0x00, 0x00, //
    0x09, 0x00, 0x05, b'e', b'm', b'p', b't', b'y', // TAG_List "empty"
    0x00, 0x00, 0x00, 0x00, 0x00, // element type End, len 0
    0x00,
];

fn simple_value() -> Value {
    let mut compound = Compound::new();
    compound.insert("byte_test", Value::Byte(113));
    compound.insert("string_test", Value::String("Hello world".to_string()));
    Value::Compound(compound)
}

#[test]
fn decodes_hand_written_bytes() {
    let (name, value) = from_bytes_auto(SIMPLE).expect("parse SIMPLE");
    assert_eq!(name, "test");
    assert_eq!(value, simple_value());

    let (name, value) = from_bytes_auto(LIST).expect("parse LIST");
    assert_eq!(name, "");
    assert_eq!(
        value,
        Value::Compound(Compound::from_entries(vec![(
            "list".to_string(),
            Value::List {
                tag: TagId::Byte,
                values: vec![Value::Byte(1), Value::Byte(2), Value::Byte(3)]
            }
        )]))
    );

    let (name, value) = from_bytes_auto(EMPTY_END_LIST).expect("parse EMPTY_END_LIST");
    assert_eq!(name, "");
    assert_eq!(
        value,
        Value::Compound(Compound::from_entries(vec![(
            "empty".to_string(),
            Value::List {
                tag: TagId::End,
                values: vec![]
            }
        )]))
    );
}

#[test]
fn encodes_to_exact_bytes() {
    let (name, value) = from_bytes_auto(SIMPLE).unwrap();
    assert_eq!(mc_nbt::to_vec(&name, &value).unwrap(), SIMPLE);

    let (name, value) = from_bytes_auto(LIST).unwrap();
    assert_eq!(mc_nbt::to_vec(&name, &value).unwrap(), LIST);

    let (name, value) = from_bytes_auto(EMPTY_END_LIST).unwrap();
    assert_eq!(mc_nbt::to_vec(&name, &value).unwrap(), EMPTY_END_LIST);
}

#[test]
fn every_tag_type_round_trips() {
    let mut inner = Compound::new();
    inner.insert("deep", Value::String("value".to_string()));

    let mut compound = Compound::new();
    compound.insert("byte", Value::Byte(-128));
    compound.insert("short", Value::Short(i16::MIN));
    compound.insert("int", Value::Int(i32::MIN));
    compound.insert("long", Value::Long(i64::MIN));
    compound.insert("float", Value::Float(-0.5));
    compound.insert("double", Value::Double(3.5));
    compound.insert("byte_array", Value::ByteArray(vec![0, -1, 127]));
    compound.insert("string", Value::String("§a✨\0".to_string()));
    compound.insert(
        "list",
        Value::List {
            tag: TagId::Int,
            values: vec![Value::Int(1), Value::Int(2)],
        },
    );
    compound.insert("nested", Value::Compound(inner));
    compound.insert("int_array", Value::IntArray(vec![i32::MAX, 0, -1]));
    compound.insert("long_array", Value::LongArray(vec![i64::MAX, -1]));

    let bytes = mc_nbt::to_vec("root", &Value::Compound(compound.clone())).unwrap();
    let (name, decoded) = mc_nbt::from_bytes_auto(&bytes).unwrap();
    assert_eq!(name, "root");
    assert_eq!(decoded, Value::Compound(compound));
}

#[test]
fn compression_is_auto_detected() {
    let mut compound = Compound::new();
    compound.insert("key", Value::Long(123456789));
    let value = Value::Compound(compound);

    for encoded in [
        mc_nbt::to_vec("lvl", &value).unwrap(),
        mc_nbt::to_vec_gzip("lvl", &value).unwrap(),
        mc_nbt::to_vec_zlib("lvl", &value).unwrap(),
    ] {
        let (name, decoded) = mc_nbt::from_bytes_auto(&encoded).unwrap();
        assert_eq!(name, "lvl");
        assert_eq!(decoded, value);
    }

    // level.dat-style: gzip output actually starts with the gzip magic.
    let gz = mc_nbt::to_vec_gzip("lvl", &value).unwrap();
    assert_eq!(&gz[..2], &[0x1f, 0x8b]);
}

#[test]
fn rejects_bad_data() {
    // Unknown tag id 13.
    assert!(matches!(
        from_bytes_auto(&[13]),
        Err(Error::UnexpectedTagId(13))
    ));
    // Root TAG_End.
    assert!(matches!(
        from_bytes_auto(&[0]),
        Err(Error::UnexpectedTagId(0))
    ));
    // Negative byte-array length.
    let negative_len = &[
        0x0A, 0x00, 0x00, //
        0x07, 0x00, 0x01, b'a', //
        0xFF, 0xFF, 0xFF, 0xFF, // length -1
        0x00,
    ];
    assert!(matches!(
        from_bytes_auto(negative_len),
        Err(Error::NegativeLength(-1))
    ));
    // Truncated stream.
    assert!(from_bytes_auto(&SIMPLE[..SIMPLE.len() - 1]).is_err());
}

#[test]
fn deep_nesting_is_rejected() {
    // Build a chain of nested empty compounds. Each level costs 3 bytes
    // to open (parent tag 0x0A + empty name 0x00 0x00) and one 0x00 to
    // close. The root consumes one depth level itself, so the deepest
    // accepted structure is MAX_DEPTH compounds in total.
    let build = |nested: u32| {
        let mut bytes = vec![0x0A, 0x00, 0x00];
        for _ in 0..nested {
            bytes.extend_from_slice(&[0x0A, 0x00, 0x00]);
        }
        bytes.extend(std::iter::repeat_n(0x00, nested as usize + 1));
        bytes
    };

    let too_deep = build(mc_nbt::MAX_DEPTH);
    assert!(matches!(
        from_bytes_auto(&too_deep),
        Err(Error::DepthExceeded)
    ));

    let max_valid = build(mc_nbt::MAX_DEPTH - 1);
    assert!(from_bytes_auto(&max_valid).is_ok());
}

#[test]
fn deep_nesting_is_clean_on_a_small_stack() {
    // Hostile NBT must fail cleanly at the depth limit even on a thread with
    // a far smaller stack than the default, in debug and release. The reader
    // and the Value drop are both iterative, so the call stack does not grow
    // with nesting.
    let build = |nested: u32| {
        let mut bytes = vec![0x0A, 0x00, 0x00];
        for _ in 0..nested {
            bytes.extend_from_slice(&[0x0A, 0x00, 0x00]);
        }
        bytes.extend(std::iter::repeat_n(0x00, nested as usize + 1));
        bytes
    };
    let too_deep = build(mc_nbt::MAX_DEPTH);
    let max_valid = build(mc_nbt::MAX_DEPTH - 1);

    let worker = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            assert!(matches!(
                from_bytes_auto(&too_deep),
                Err(Error::DepthExceeded)
            ));
            let parsed = from_bytes_auto(&max_valid).expect("max-depth valid NBT parses");
            drop(parsed); // must not overflow on drop either
        })
        .expect("spawn small-stack thread");
    worker.join().expect("small-stack parse must not panic");
}

#[test]
fn compound_insert_replaces_in_place() {
    let mut compound = Compound::new();
    compound.insert("a", Value::Int(1));
    compound.insert("b", Value::Int(2));
    compound.insert("a", Value::Int(3)); // replaces, keeps position
    let names: Vec<&str> = compound.iter().map(|(k, _)| k).collect();
    assert_eq!(names, ["a", "b"]);
    assert_eq!(compound.get("a"), Some(&Value::Int(3)));
    assert_eq!(compound.get("missing"), None);
    assert_eq!(compound.len(), 2);
}
