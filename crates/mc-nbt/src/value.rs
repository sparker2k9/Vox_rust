//! The NBT data model: tag ids, values, and an insertion-ordered compound.
//!
//! Compounds deliberately keep insertion order (a `Vec` of pairs) instead
//! of a hash map: NBT is a serialization format where byte-for-byte
//! round-tripping matters for parity, and map types would scramble key
//! order.

use crate::Result;

/// The 13 NBT tag types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TagId {
    End,
    Byte,
    Short,
    Int,
    Long,
    Float,
    Double,
    ByteArray,
    String,
    List,
    Compound,
    IntArray,
    LongArray,
}

impl TagId {
    /// Maps a raw tag byte to a tag id.
    pub fn from_u8(raw: u8) -> Result<TagId> {
        match raw {
            0 => Ok(TagId::End),
            1 => Ok(TagId::Byte),
            2 => Ok(TagId::Short),
            3 => Ok(TagId::Int),
            4 => Ok(TagId::Long),
            5 => Ok(TagId::Float),
            6 => Ok(TagId::Double),
            7 => Ok(TagId::ByteArray),
            8 => Ok(TagId::String),
            9 => Ok(TagId::List),
            10 => Ok(TagId::Compound),
            11 => Ok(TagId::IntArray),
            12 => Ok(TagId::LongArray),
            other => Err(crate::Error::UnexpectedTagId(other)),
        }
    }

    /// The raw tag byte.
    pub const fn to_u8(self) -> u8 {
        self as u8
    }
}

/// An insertion-ordered compound: `(name, value)` pairs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Compound {
    entries: Vec<(String, Value)>,
}

impl Compound {
    /// Creates an empty compound.
    pub fn new() -> Self {
        Compound {
            entries: Vec::new(),
        }
    }

    /// Builds a compound from `(name, value)` pairs in order.
    pub fn from_entries(entries: Vec<(String, Value)>) -> Self {
        Compound { entries }
    }

    /// Looks a value up by name.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.entries.iter().find(|(k, _)| k == name).map(|(_, v)| v)
    }

    /// Inserts or replaces a value. Replacement keeps the original
    /// position (matching Java's `CompoundTag#put` semantics closely
    /// enough for serialization purposes: order of *other* keys never
    /// changes).
    pub fn insert(&mut self, name: impl Into<String>, value: Value) -> Option<Value> {
        let name = name.into();
        if let Some(slot) = self.entries.iter_mut().find(|(k, _)| *k == name) {
            return Some(std::mem::replace(&mut slot.1, value));
        }
        self.entries.push((name, value));
        None
    }

    /// Iterates `(name, value)` pairs in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the compound has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl FromIterator<(String, Value)> for Compound {
    fn from_iter<I: IntoIterator<Item = (String, Value)>>(iter: I) -> Self {
        Compound {
            entries: iter.into_iter().collect(),
        }
    }
}

/// Any NBT value. Lists keep their declared element tag so that empty
/// lists round-trip exactly (the vanilla format stores the element type
/// even when the list is empty, and older versions wrote `TAG_End`).
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<i8>),
    String(String),
    List { tag: TagId, values: Vec<Value> },
    Compound(Compound),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Value {
    /// The tag id this value serializes as.
    pub fn tag_id(&self) -> TagId {
        match self {
            Value::Byte(_) => TagId::Byte,
            Value::Short(_) => TagId::Short,
            Value::Int(_) => TagId::Int,
            Value::Long(_) => TagId::Long,
            Value::Float(_) => TagId::Float,
            Value::Double(_) => TagId::Double,
            Value::ByteArray(_) => TagId::ByteArray,
            Value::String(_) => TagId::String,
            Value::List { .. } => TagId::List,
            Value::Compound(_) => TagId::Compound,
            Value::IntArray(_) => TagId::IntArray,
            Value::LongArray(_) => TagId::LongArray,
        }
    }
}

/// Moves a value's children onto `work` so the value itself becomes a leaf.
///
/// Used by the iterative [`Drop`] implementation: a deeply nested tree is
/// torn down with an explicit heap worklist instead of the call stack, so a
/// hostile 512-deep structure cannot overflow the thread stack while being
/// dropped. Flat buffers are released here too, because implementing `Drop`
/// stops the compiler from auto-dropping the fields.
fn take_children(value: &mut Value, work: &mut Vec<Value>) {
    match value {
        Value::List { values, .. } => work.append(values),
        Value::Compound(compound) => {
            work.extend(compound.entries.drain(..).map(|(_, value)| value))
        }
        Value::ByteArray(values) => {
            let _ = std::mem::take(values);
        }
        Value::String(text) => {
            let _ = std::mem::take(text);
        }
        Value::IntArray(values) => {
            let _ = std::mem::take(values);
        }
        Value::LongArray(values) => {
            let _ = std::mem::take(values);
        }
        _ => {}
    }
}

impl Drop for Value {
    fn drop(&mut self) {
        let mut work: Vec<Value> = Vec::new();
        take_children(self, &mut work);
        while let Some(mut value) = work.pop() {
            take_children(&mut value, &mut work);
            // `value` is a leaf now; dropping it does not recurse.
        }
    }
}
