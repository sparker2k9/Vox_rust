//! Baking: resolve a model's parent chain and elements into quads in 0..1
//! block space, applying element rotation (with rescale) and the variant's
//! x/y rotation + uvlock. Also computes the derived facts the mesher will
//! need later (full-face coverage, is_full_cube, render layer, textures).
//!
//! Nothing here touches the GPU, shaders or the existing name-based mesher.

use std::collections::{BTreeMap, BTreeSet};

use crate::blockstate::Variant;
use crate::model::{parse_model, Axis, FaceDirection, Model};
use crate::resource::ResourceSource;

/// The vanilla render layers (decided in code, not data).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RenderLayer {
    #[default]
    Solid,
    Cutout,
    Translucent,
}

/// One baked quad.
#[derive(Clone, Debug, PartialEq)]
pub struct Quad {
    /// Four corners in 0..1 block space, counter-clockwise from outside.
    pub positions: [[f32; 3]; 4],
    /// UVs in texture-pixel units (map to the atlas later).
    pub uv: [[f32; 2]; 4],
    pub normal: [f32; 3],
    pub direction: FaceDirection,
    pub cullface: Option<FaceDirection>,
    pub tintindex: Option<i32>,
    pub shade: bool,
    pub texture: String,
}

/// A baked model plus derived facts.
#[derive(Clone, Debug, Default)]
pub struct BakedModel {
    pub quads: Vec<Quad>,
    /// For each face direction, whether the model fully covers that block face
    /// with an opaque face.
    pub face_covers_opaque: [bool; 6],
    pub is_full_cube: bool,
    pub layer: RenderLayer,
    pub textures: Vec<String>,
}

impl BakedModel {
    pub fn covers_opaque(&self, dir: FaceDirection) -> bool {
        self.face_covers_opaque[dir as usize]
    }
}

/// A distinct failure, logged once.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Failure {
    pub block: String,
    pub detail: String,
}

/// Mutable state threaded through a bake.
pub struct BakeContext<'a> {
    pub source: &'a dyn ResourceSource,
    cache: BTreeMap<String, BakedModel>,
    failures: BTreeSet<Failure>,
}

impl<'a> BakeContext<'a> {
    pub fn new(source: &'a dyn ResourceSource) -> Self {
        BakeContext {
            source,
            cache: BTreeMap::new(),
            failures: BTreeSet::new(),
        }
    }

    pub fn fail(&mut self, block: &str, detail: String) {
        let failure = Failure {
            block: block.to_string(),
            detail,
        };
        if self.failures.insert(failure.clone()) {
            tracing::warn!(block = %failure.block, detail = %failure.detail, "model bake failure");
        }
    }

    pub fn failures(&self) -> &BTreeSet<Failure> {
        &self.failures
    }

    /// Bakes (or returns a cached) model by name, e.g. `block/stone`.
    pub fn model(&mut self, name: &str) -> BakedModel {
        let key = crate::resource::bare(name).to_string();
        if let Some(model) = self.cache.get(&key) {
            return model.clone();
        }
        let model = self.bake_uncached(&key);
        self.cache.insert(key, model.clone());
        model
    }

    fn bake_uncached(&mut self, name: &str) -> BakedModel {
        // Normalize `minecraft:block/stone` → `block/stone` (jar key form).
        let key = crate::resource::bare(name).to_string();
        let Some(bytes) = self.source.model(&key) else {
            self.fail(name, "missing model".to_string());
            return fallback_model(name);
        };
        let model = match parse_model(&bytes) {
            Ok(model) => model,
            Err(e) => {
                self.fail(name, e);
                return fallback_model(name);
            }
        };
        // Resolve the parent chain (child overrides parent textures/elements).
        let mut chain: Vec<Model> = vec![model];
        let mut seen = BTreeSet::new();
        seen.insert(name.to_string());
        loop {
            let parent = chain.last().and_then(|m| m.parent.clone());
            let Some(parent) = parent else { break };
            let parent = crate::resource::bare(&parent).to_string();
            let path = if parent.starts_with("block/") || parent.starts_with("item/") {
                parent.clone()
            } else {
                format!("block/{parent}")
            };
            if !seen.insert(path.clone()) {
                self.fail(name, format!("parent loop at {path}"));
                break;
            }
            let Some(bytes) = self.source.model(&path) else {
                self.fail(name, format!("missing parent {path}"));
                break;
            };
            let model = match parse_model(&bytes) {
                Ok(model) => model,
                Err(e) => {
                    self.fail(name, format!("bad parent {path}: {e}"));
                    break;
                }
            };
            chain.push(model);
        }
        // Merge textures from the root parent down to the child.
        let mut textures = BTreeMap::new();
        for model in chain.iter().rev() {
            for (key, value) in &model.textures {
                textures.insert(key.clone(), value.clone());
            }
        }
        let elements: Vec<_> = chain.iter().flat_map(|m| m.elements.iter()).collect();
        let baked = self.bake_elements(name, &textures, &elements);
        if baked.quads.is_empty() {
            fallback_model(name)
        } else {
            baked
        }
    }

    #[allow(clippy::field_reassign_with_default)]
    fn bake_elements(
        &mut self,
        block: &str,
        textures: &BTreeMap<String, String>,
        elements: &[&crate::model::Element],
    ) -> BakedModel {
        let mut baked = BakedModel::default();
        let mut distinct = BTreeSet::new();
        for element in elements {
            for (dir_key, face) in &element.faces {
                let Some(direction) = FaceDirection::from_key(dir_key) else {
                    continue;
                };
                let texture_ref = face
                    .texture
                    .clone()
                    .unwrap_or_else(|| "#missing".to_string());
                let texture = resolve_texture(textures, &texture_ref);
                if texture == "missing" {
                    self.fail(block, format!("missing texture {texture_ref}"));
                }
                distinct.insert(texture.clone());
                let (positions, uv) = element_face(element, direction, face);
                baked.quads.push(Quad {
                    positions,
                    uv,
                    normal: direction.normal(),
                    direction,
                    cullface: face.cullface,
                    tintindex: face.tintindex,
                    shade: face.shade.unwrap_or(true),
                    texture,
                });
            }
        }
        baked.textures = distinct.into_iter().collect();
        baked.layer = layer_for(&baked.textures, self.source);
        compute_coverage(&mut baked);
        baked
    }
}

fn resolve_texture(textures: &BTreeMap<String, String>, reference: &str) -> String {
    // Texture keys in the model include the leading `#`.
    let value = textures.get(reference).or_else(|| {
        reference
            .strip_prefix('#')
            .and_then(|key| textures.get(key))
    });
    match value {
        Some(value) => crate::resource::bare(value).to_string(),
        None => "missing".to_string(),
    }
}

fn layer_for(textures: &[String], source: &dyn ResourceSource) -> RenderLayer {
    let mut layer = RenderLayer::Solid;
    for texture in textures {
        let override_layer = override_layer(texture);
        let this = match source.texture(texture) {
            Some(bytes) => classify_alpha(&bytes),
            None => RenderLayer::Cutout,
        };
        let this = override_layer.unwrap_or(this);
        layer = most_translucent(layer, this);
    }
    layer
}

fn most_translucent(a: RenderLayer, b: RenderLayer) -> RenderLayer {
    if a == RenderLayer::Translucent || b == RenderLayer::Translucent {
        RenderLayer::Translucent
    } else if a == RenderLayer::Cutout || b == RenderLayer::Cutout {
        RenderLayer::Cutout
    } else {
        RenderLayer::Solid
    }
}

/// Classifies a texture by its alpha channel.
fn classify_alpha(bytes: &[u8]) -> RenderLayer {
    let Ok(image) = image::load_from_memory(bytes) else {
        return RenderLayer::Cutout;
    };
    let rgba = image.to_rgba8();
    let mut has_transparent = false;
    let mut has_partial = false;
    for pixel in rgba.pixels() {
        match pixel[3] {
            0 => has_transparent = true,
            255 => {}
            _ => has_partial = true,
        }
    }
    if has_partial {
        RenderLayer::Translucent
    } else if has_transparent {
        RenderLayer::Cutout
    } else {
        RenderLayer::Solid
    }
}

/// A small name-based override table for known cases (documented as a guess
/// where vanilla decides in code).
fn override_layer(texture: &str) -> Option<RenderLayer> {
    let name = texture.rsplit('/').next().unwrap_or(texture);
    Some(match name {
        "water_still" | "water_flow" | "water_overlay" => RenderLayer::Translucent,
        "ice" | "frosted_ice" => RenderLayer::Translucent,
        "slime_block" | "honey_block" => RenderLayer::Translucent,
        "glass" | "glass_pane_top" => RenderLayer::Cutout,
        "oak_leaves"
        | "spruce_leaves"
        | "birch_leaves"
        | "jungle_leaves"
        | "acacia_leaves"
        | "dark_oak_leaves"
        | "mangrove_leaves"
        | "cherry_leaves"
        | "azalea_leaves"
        | "flowering_azalea_leaves" => RenderLayer::Cutout,
        _ => return None,
    })
}

fn compute_coverage(baked: &mut BakedModel) {
    // Approximate: a model whose overall layer is translucent is treated as
    // not occluding; per-quad opacity refinement is left to C2b.
    let opaque = baked.layer != RenderLayer::Translucent;
    let mut covers = [false; 6];
    if opaque {
        for quad in &baked.quads {
            if face_spans_full_block(quad) {
                covers[quad.direction as usize] = true;
            }
        }
    }
    baked.face_covers_opaque = covers;
    baked.is_full_cube = covers.iter().all(|c| *c);
}

struct EmptySource;
impl ResourceSource for EmptySource {
    fn blockstate(&self, _name: &str) -> Option<Vec<u8>> {
        None
    }
    fn model(&self, _path: &str) -> Option<Vec<u8>> {
        None
    }
    fn texture(&self, _path: &str) -> Option<Vec<u8>> {
        None
    }
    fn texture_names(&self) -> Vec<String> {
        Vec::new()
    }
}

fn face_spans_full_block(quad: &Quad) -> bool {
    // The normal axis must lie on 0 or 1; the two varying axes must span 0..1.
    let mut mins = [f32::MAX; 3];
    let mut maxs = [f32::MIN; 3];
    for p in quad.positions {
        for a in 0..3 {
            mins[a] = mins[a].min(p[a]);
            maxs[a] = maxs[a].max(p[a]);
        }
    }
    // The two axes that vary across the face must span 0..1; the normal axis
    // may sit anywhere (a slab top at 0.5 still fully covers the up face).
    for a in 0..3 {
        if quad.normal[a] == 0.0 && (mins[a].abs() > 1e-3 || (maxs[a] - 1.0).abs() > 1e-3) {
            return false;
        }
    }
    true
}

fn element_face(
    element: &crate::model::Element,
    direction: FaceDirection,
    face: &crate::model::Face,
) -> ([[f32; 3]; 4], [[f32; 2]; 4]) {
    // Vanilla element coordinates are 0..16; bake into 0..1 block space.
    let from = [
        element.from[0] / 16.0,
        element.from[1] / 16.0,
        element.from[2] / 16.0,
    ];
    let to = [
        element.to[0] / 16.0,
        element.to[1] / 16.0,
        element.to[2] / 16.0,
    ];
    let corners = base_corners(from, to, direction);
    // Element rotation (with optional rescale).
    let corners = if let Some(rotation) = &element.rotation {
        let origin = [
            rotation.origin[0] / 16.0,
            rotation.origin[1] / 16.0,
            rotation.origin[2] / 16.0,
        ];
        let rotated: Vec<[f32; 3]> = corners
            .iter()
            .map(|p| rotate(*p, origin, rotation.axis, rotation.angle))
            .collect();
        if rotation.rescale {
            let mut mins = [f32::MAX; 3];
            let mut maxs = [f32::MIN; 3];
            for p in &rotated {
                for a in 0..3 {
                    mins[a] = mins[a].min(p[a]);
                    maxs[a] = maxs[a].max(p[a]);
                }
            }
            let scale = (0.5f32 / (maxs[0] - mins[0]).max(1e-3))
                .min(0.5 / (maxs[1] - mins[1]).max(1e-3))
                .min(0.5 / (maxs[2] - mins[2]).max(1e-3));
            rotated
                .iter()
                .map(|p| {
                    [
                        (p[0] - mins[0]) * scale + mins[0],
                        (p[1] - mins[1]) * scale + mins[1],
                        (p[2] - mins[2]) * scale + mins[2],
                    ]
                })
                .collect()
        } else {
            rotated
        }
    } else {
        corners.to_vec()
    };
    let uv = face_uv(face, from, to, direction);
    (corners.try_into().expect("4 corners"), uv)
}

fn base_corners(from: [f32; 3], to: [f32; 3], dir: FaceDirection) -> [[f32; 3]; 4] {
    match dir {
        FaceDirection::Up => [
            [from[0], to[1], from[2]],
            [from[0], to[1], to[2]],
            [to[0], to[1], to[2]],
            [to[0], to[1], from[2]],
        ],
        FaceDirection::Down => [
            [from[0], from[1], from[2]],
            [to[0], from[1], from[2]],
            [to[0], from[1], to[2]],
            [from[0], from[1], to[2]],
        ],
        FaceDirection::North => [
            [to[0], from[1], from[2]],
            [from[0], from[1], from[2]],
            [from[0], to[1], from[2]],
            [to[0], to[1], from[2]],
        ],
        FaceDirection::South => [
            [from[0], from[1], to[2]],
            [to[0], from[1], to[2]],
            [to[0], to[1], to[2]],
            [from[0], to[1], to[2]],
        ],
        FaceDirection::West => [
            [from[0], from[1], from[2]],
            [from[0], from[1], to[2]],
            [from[0], to[1], to[2]],
            [from[0], to[1], from[2]],
        ],
        FaceDirection::East => [
            [to[0], from[1], to[2]],
            [to[0], from[1], from[2]],
            [to[0], to[1], from[2]],
            [to[0], to[1], to[2]],
        ],
    }
}

fn face_uv(
    face: &crate::model::Face,
    from: [f32; 3],
    to: [f32; 3],
    dir: FaceDirection,
) -> [[f32; 2]; 4] {
    if let Some([u0, v0, u1, v1]) = face.uv {
        return [[u0, v0], [u0, v1], [u1, v1], [u1, v0]];
    }
    // Auto UV from the element bounds, in texture-pixel units (0..16).
    let (u0, v0, u1, v1) = match dir {
        FaceDirection::Up | FaceDirection::Down => {
            (from[0] * 16.0, from[2] * 16.0, to[0] * 16.0, to[2] * 16.0)
        }
        FaceDirection::North | FaceDirection::South => {
            (from[0] * 16.0, from[1] * 16.0, to[0] * 16.0, to[1] * 16.0)
        }
        FaceDirection::East | FaceDirection::West => {
            (from[2] * 16.0, from[1] * 16.0, to[2] * 16.0, to[1] * 16.0)
        }
    };
    [[u0, v0], [u0, v1], [u1, v1], [u1, v0]]
}

fn rotate(p: [f32; 3], origin: [f32; 3], axis: Axis, degrees: f32) -> [f32; 3] {
    let r = degrees.to_radians();
    let (s, c) = (r.sin(), r.cos());
    let q = [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]];
    let out = match axis {
        Axis::X => [q[0], q[1] * c - q[2] * s, q[1] * s + q[2] * c],
        Axis::Y => [q[0] * c + q[2] * s, q[1], -q[0] * s + q[2] * c],
        Axis::Z => [q[0] * c - q[1] * s, q[0] * s + q[1] * c, q[2]],
    };
    [out[0] + origin[0], out[1] + origin[1], out[2] + origin[2]]
}

/// Applies a variant's x/y rotation (about the block centre) and uvlock to a
/// baked model. uvlock keeps UVs fixed to the block (counter-rotating the face
/// direction); the exact vanilla behaviour is a documented approximation.
pub fn apply_variant(model: &mut BakedModel, variant: &Variant) {
    if variant.x == 0 && variant.y == 0 {
        return;
    }
    let centre = [0.5, 0.5, 0.5];
    for quad in &mut model.quads {
        for p in &mut quad.positions {
            *p = rotate(*p, centre, Axis::X, variant.x as f32);
        }
        for p in &mut quad.positions {
            *p = rotate(*p, centre, Axis::Y, variant.y as f32);
        }
        if !variant.uvlock {
            quad.normal = rotate(quad.normal, [0.0, 0.0, 0.0], Axis::X, variant.x as f32);
            quad.normal = rotate(quad.normal, [0.0, 0.0, 0.0], Axis::Y, variant.y as f32);
        }
    }
    compute_coverage(model);
}

/// The missing-model fallback: a flagged cube with the missing texture name.
pub fn fallback_model(missing: &str) -> BakedModel {
    let texture = if missing == "missing" {
        "missing".to_string()
    } else {
        format!("missing:{missing}")
    };
    let element = crate::model::Element {
        from: [0.0, 0.0, 0.0],
        to: [1.0, 1.0, 1.0],
        rotation: None,
        faces: ["north", "east", "south", "west", "up", "down"]
            .iter()
            .map(|k| {
                (
                    k.to_string(),
                    crate::model::Face {
                        texture: Some("#missing".to_string()),
                        ..Default::default()
                    },
                )
            })
            .collect(),
    };
    let textures = BTreeMap::new();
    let elements = vec![&element];
    let mut ctx = BakeContext::new(&EmptySource);
    let mut baked = ctx.bake_elements("missing", &textures, &elements);
    baked.textures = vec![texture];
    baked.layer = RenderLayer::Cutout;
    compute_coverage(&mut baked);
    baked
}
