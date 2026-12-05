//! Vanilla model JSON: `parent`, `textures`, `elements` (+ rotation, faces),
//! and the read-but-unused `ambientocclusion`/`display`/`gui_light`.
//!
//! Parsed manually from `serde_json::Value` (no serde derive needed).

use serde_json::Value;
use std::collections::BTreeMap;

/// One of the six block faces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FaceDirection {
    North,
    East,
    South,
    West,
    Up,
    Down,
}

impl FaceDirection {
    pub fn from_key(key: &str) -> Option<FaceDirection> {
        Some(match key {
            "north" => FaceDirection::North,
            "east" => FaceDirection::East,
            "south" => FaceDirection::South,
            "west" => FaceDirection::West,
            "up" => FaceDirection::Up,
            "down" => FaceDirection::Down,
            _ => return None,
        })
    }
    /// Outward normal.
    pub fn normal(self) -> [f32; 3] {
        match self {
            FaceDirection::North => [0.0, 0.0, -1.0],
            FaceDirection::East => [1.0, 0.0, 0.0],
            FaceDirection::South => [0.0, 0.0, 1.0],
            FaceDirection::West => [-1.0, 0.0, 0.0],
            FaceDirection::Up => [0.0, 1.0, 0.0],
            FaceDirection::Down => [0.0, -1.0, 0.0],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    fn from_str(s: &str) -> Option<Axis> {
        Some(match s {
            "x" => Axis::X,
            "y" => Axis::Y,
            "z" => Axis::Z,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub struct ElementRotation {
    pub origin: [f32; 3],
    pub axis: Axis,
    pub angle: f32,
    pub rescale: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Face {
    pub uv: Option<[f32; 4]>,
    pub texture: Option<String>,
    pub cullface: Option<FaceDirection>,
    pub rotation: Option<f32>,
    pub tintindex: Option<i32>,
    pub shade: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct Element {
    pub from: [f32; 3],
    pub to: [f32; 3],
    pub rotation: Option<ElementRotation>,
    pub faces: BTreeMap<String, Face>,
}

#[derive(Clone, Debug, Default)]
pub struct Model {
    pub parent: Option<String>,
    pub textures: BTreeMap<String, String>,
    pub elements: Vec<Element>,
    pub ambient_occlusion: Option<bool>,
    pub display: Option<Value>,
    pub gui_light: Option<String>,
}

fn f32_at(v: &Value, key: &str) -> Option<f32> {
    v.get(key)?.as_f64().map(|x| x as f32)
}

fn arr3(v: &Value, key: &str) -> Option<[f32; 3]> {
    let a = v.get(key)?.as_array()?;
    if a.len() < 3 {
        return None;
    }
    Some([
        a[0].as_f64()? as f32,
        a[1].as_f64()? as f32,
        a[2].as_f64()? as f32,
    ])
}

fn parse_face(v: &Value) -> Face {
    let mut face = Face::default();
    if let Some(uv) = v.get("uv").and_then(Value::as_array) {
        if uv.len() >= 4 {
            face.uv = Some([
                uv[0].as_f64().unwrap_or(0.0) as f32,
                uv[1].as_f64().unwrap_or(0.0) as f32,
                uv[2].as_f64().unwrap_or(0.0) as f32,
                uv[3].as_f64().unwrap_or(0.0) as f32,
            ]);
        }
    }
    face.texture = v.get("texture").and_then(Value::as_str).map(str::to_string);
    face.cullface = v
        .get("cullface")
        .and_then(Value::as_str)
        .and_then(FaceDirection::from_key);
    face.rotation = f32_at(v, "rotation");
    face.tintindex = v.get("tintindex").and_then(Value::as_i64).map(|x| x as i32);
    face.shade = v.get("shade").and_then(Value::as_bool);
    face
}

fn parse_element(v: &Value) -> Option<Element> {
    let from = arr3(v, "from")?;
    let to = arr3(v, "to")?;
    let rotation = v.get("rotation").and_then(|r| {
        Some(ElementRotation {
            origin: arr3(r, "origin")?,
            axis: Axis::from_str(r.get("axis")?.as_str()?)?,
            angle: r.get("angle").and_then(Value::as_f64)? as f32,
            rescale: r.get("rescale").and_then(Value::as_bool).unwrap_or(false),
        })
    });
    let mut faces = BTreeMap::new();
    if let Some(map) = v.get("faces").and_then(Value::as_object) {
        for (key, value) in map {
            if FaceDirection::from_key(key).is_some() {
                faces.insert(key.clone(), parse_face(value));
            }
        }
    }
    Some(Element {
        from,
        to,
        rotation,
        faces,
    })
}

#[allow(clippy::field_reassign_with_default)]
pub fn parse_model(bytes: &[u8]) -> Result<Model, String> {
    let v: Value = serde_json::from_slice(bytes).map_err(|e| format!("invalid model JSON: {e}"))?;
    let mut model = Model::default();
    model.parent = v.get("parent").and_then(Value::as_str).map(str::to_string);
    if let Some(textures) = v.get("textures").and_then(Value::as_object) {
        for (key, value) in textures {
            if let Some(name) = value.as_str() {
                model.textures.insert(key.clone(), name.to_string());
            }
        }
    }
    if let Some(elements) = v.get("elements").and_then(Value::as_array) {
        for element in elements {
            if let Some(element) = parse_element(element) {
                model.elements.push(element);
            }
        }
    }
    model.ambient_occlusion = v.get("ambientocclusion").and_then(Value::as_bool);
    model.display = v.get("display").cloned();
    model.gui_light = v
        .get("gui_light")
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(model)
}
