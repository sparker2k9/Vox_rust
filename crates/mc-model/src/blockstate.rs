//! Vanilla blockstate JSON: `variants` (property matching, x/y rotation,
//! uvlock, weighted alternatives) and `multipart` (conditions with AND/OR and
//! `|` value lists).

use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct Variant {
    pub model: String,
    pub x: i32,
    pub y: i32,
    pub uvlock: bool,
    pub weight: i32,
}

#[derive(Clone, Debug)]
pub struct MultipartCase {
    pub when: Condition,
    pub apply: Vec<Variant>,
}

#[derive(Clone, Debug)]
pub enum Condition {
    /// All sub-conditions must match (AND).
    And(Vec<Condition>),
    /// Any sub-condition may match (OR).
    Or(Vec<Condition>),
    /// A property must be one of the listed values.
    Match(String, Vec<String>),
}

impl Condition {
    /// Whether the condition holds for the given state properties.
    pub fn matches(&self, props: &[(String, String)]) -> bool {
        match self {
            Condition::And(list) => list.iter().all(|c| c.matches(props)),
            Condition::Or(list) => list.iter().any(|c| c.matches(props)),
            Condition::Match(prop, values) => props
                .iter()
                .find(|(key, _)| key == prop)
                .map(|(_, value)| values.iter().any(|v| v == value))
                .unwrap_or(false),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Blockstate {
    Variants(BTreeMap<String, Vec<Variant>>),
    Multipart(Vec<MultipartCase>),
}

fn parse_variant(v: &Value) -> Option<Variant> {
    let model = v.get("model")?.as_str()?.to_string();
    Some(Variant {
        model,
        x: v.get("x").and_then(Value::as_i64).unwrap_or(0) as i32,
        y: v.get("y").and_then(Value::as_i64).unwrap_or(0) as i32,
        uvlock: v.get("uvlock").and_then(Value::as_bool).unwrap_or(false),
        weight: v.get("weight").and_then(Value::as_i64).unwrap_or(1) as i32,
    })
}

fn parse_variants(value: &Value) -> Vec<Variant> {
    match value {
        Value::Array(list) => list.iter().filter_map(parse_variant).collect(),
        Value::Object(_) => parse_variant(value).into_iter().collect(),
        _ => Vec::new(),
    }
}

fn parse_when(value: &Value) -> Condition {
    match value {
        // A list of condition objects is OR.
        Value::Array(list) => Condition::Or(list.iter().map(parse_when).collect()),
        Value::Object(map) => {
            let mut parts = Vec::new();
            for (prop, raw) in map {
                let values: Vec<String> = match raw {
                    Value::String(s) => s.split('|').map(str::to_string).collect(),
                    Value::Array(items) => items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect(),
                    _ => Vec::new(),
                };
                parts.push(Condition::Match(prop.clone(), values));
            }
            if parts.len() == 1 {
                parts.pop().expect("one part")
            } else {
                Condition::And(parts)
            }
        }
        _ => Condition::And(Vec::new()),
    }
}

pub fn parse_blockstate(bytes: &[u8]) -> Result<Blockstate, String> {
    let v: Value =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid blockstate JSON: {e}"))?;
    let obj = v
        .as_object()
        .ok_or_else(|| "blockstate is not an object".to_string())?;
    if let Some(variants) = obj.get("variants").and_then(Value::as_object) {
        let mut map = BTreeMap::new();
        for (key, value) in variants {
            map.insert(key.clone(), parse_variants(value));
        }
        return Ok(Blockstate::Variants(map));
    }
    if let Some(multipart) = obj.get("multipart").and_then(Value::as_array) {
        let mut cases = Vec::new();
        for case in multipart {
            let when = case
                .get("when")
                .map(parse_when)
                .unwrap_or(Condition::And(Vec::new()));
            let apply = case.get("apply").map(parse_variants).unwrap_or_default();
            cases.push(MultipartCase { when, apply });
        }
        return Ok(Blockstate::Multipart(cases));
    }
    Err("blockstate has neither variants nor multipart".to_string())
}

/// Deterministically picks a variant from a weighted list.
///
/// Vanilla picks by a position-based random hash (`BlockPos` → `Random`), so
/// the same block always chooses the same alternative. We cannot verify the
/// exact vanilla hash from the data we have, so this is a documented
/// approximation: a stable position hash selects a cumulative-weight bucket.
/// It is deterministic per position, which is the observable property that
/// matters for rendering.
pub fn choose_variant(variants: &[Variant], x: i32, y: i32, z: i32) -> &Variant {
    let total: i64 = variants.iter().map(|v| i64::from(v.weight.max(1))).sum();
    if total <= 0 {
        return &variants[0];
    }
    // A stable 64-bit mix of the position.
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for value in [x as u64, y as u64, z as u64] {
        h ^= value;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut bucket = (h % total as u64) as i64;
    for variant in variants {
        bucket -= i64::from(variant.weight.max(1));
        if bucket < 0 {
            return variant;
        }
    }
    &variants[variants.len() - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn condition_and_or_and_lists() {
        let cond = parse_when(&serde_json::json!({"a": "1|2", "b": "3"}));
        assert!(cond.matches(&props(&[("a", "1"), ("b", "3")])));
        assert!(!cond.matches(&props(&[("a", "1"), ("b", "4")])));
        let or = parse_when(&serde_json::json!([{"a": "1"}, {"a": "2"}]));
        assert!(or.matches(&props(&[("a", "2")])));
        assert!(!or.matches(&props(&[("a", "3")])));
    }

    #[test]
    fn weighted_choice_is_deterministic() {
        let variants = vec![
            Variant {
                model: "a".into(),
                x: 0,
                y: 0,
                uvlock: false,
                weight: 1,
            },
            Variant {
                model: "b".into(),
                x: 0,
                y: 0,
                uvlock: false,
                weight: 3,
            },
        ];
        let first = choose_variant(&variants, 4, 5, 6).model.clone();
        let second = choose_variant(&variants, 4, 5, 6).model.clone();
        assert_eq!(first, second);
    }
}
