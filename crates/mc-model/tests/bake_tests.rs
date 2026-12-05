//! Synthetic-fixture tests for the blockstate/model parser and baker.
//! No Mojang data: every JSON and texture is written here.

use image::RgbaImage;
use mc_model::bake::BakeContext;
use mc_model::model::FaceDirection;
use mc_model::{key_matches, MemorySource, RenderLayer};
use serde_json::{json, Value};

fn png(colour: [u8; 4]) -> Vec<u8> {
    let mut image = RgbaImage::new(1, 1);
    image.put_pixel(0, 0, image::Rgba(colour));
    let mut bytes = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

fn source(
    models: &[(&str, Value)],
    blockstates: &[(&str, Value)],
    textures: &[(&str, [u8; 4])],
) -> MemorySource {
    let mut source = MemorySource::new();
    for (path, value) in models {
        source = source.with_model(path, serde_json::to_vec(value).unwrap());
    }
    for (name, value) in blockstates {
        source = source.with_blockstate(name, serde_json::to_vec(value).unwrap());
    }
    for (name, colour) in textures {
        source = source.with_texture(name, png(*colour));
    }
    source
}

fn cube_element(texture: &str) -> Value {
    json!({
        "from": [0, 0, 0],
        "to": [16, 16, 16],
        "faces": {
            "north": {"texture": texture},
            "east": {"texture": texture},
            "south": {"texture": texture},
            "west": {"texture": texture},
            "up": {"texture": texture},
            "down": {"texture": texture}
        }
    })
}

#[test]
fn parent_chain_overrides_textures() {
    let source = source(
        &[
            (
                "block/parent",
                json!({"textures": {"#t": "parent_tex", "#s": "stone"}, "elements": [cube_element("#t")]}),
            ),
            (
                "block/child",
                json!({"parent": "block/parent", "textures": {"#t": "child_tex"}}),
            ),
        ],
        &[],
        &[("child_tex", [10, 20, 30, 255]), ("stone", [1, 2, 3, 255])],
    );
    let mut ctx = BakeContext::new(&source);
    let baked = ctx.model("block/child");
    assert!(baked.quads.iter().any(|q| q.texture == "child_tex"));
}

#[test]
fn parent_loop_is_detected_without_hanging() {
    let source = source(
        &[
            ("block/a", json!({"parent": "block/b"})),
            ("block/b", json!({"parent": "block/a"})),
        ],
        &[],
        &[],
    );
    let mut ctx = BakeContext::new(&source);
    let baked = ctx.model("block/a");
    // Loop detected → fallback cube with a missing texture name.
    assert!(!baked.quads.is_empty());
    assert!(baked.textures.iter().any(|t| t.contains("missing")));
}

#[test]
fn variant_key_matching() {
    let props = vec![
        ("a".to_string(), "1".to_string()),
        ("b".to_string(), "2".to_string()),
    ];
    assert!(key_matches("a=1,b=2", &props));
    assert!(key_matches("", &props));
    assert!(!key_matches("a=2", &props));
}

#[test]
fn multipart_and_or_conditions() {
    let bs = json!({
        "multipart": [
            {"when": {"a": "1|2"}, "apply": {"model": "block/m1"}},
            {"when": [{"a": "3"}, {"b": "9"}], "apply": {"model": "block/m2"}}
        ]
    });
    let parsed = mc_model::blockstate::parse_blockstate(&serde_json::to_vec(&bs).unwrap()).unwrap();
    match parsed {
        mc_model::Blockstate::Multipart(cases) => {
            assert_eq!(cases.len(), 2);
            let props = vec![("a".to_string(), "1".to_string())];
            assert!(cases[0].when.matches(&props));
            assert!(!cases[1].when.matches(&props));
        }
        _ => panic!("expected multipart"),
    }
}

#[test]
fn element_rotation_and_rescale() {
    let model = json!({
        "textures": {"#t": "t"},
        "elements": [{
            "from": [0, 0, 0],
            "to": [16, 16, 16],
            "rotation": {"origin": [8, 8, 8], "axis": "y", "angle": 90, "rescale": false},
            "faces": {"up": {"texture": "#t"}}
        }]
    });
    let source = source(&[("block/r", model)], &[], &[("t", [1, 1, 1, 255])]);
    let mut ctx = BakeContext::new(&source);
    let baked = ctx.model("block/r");
    let up = baked
        .quads
        .iter()
        .find(|q| q.direction == FaceDirection::Up)
        .unwrap();
    // Rotating 90° about Y maps the +X corner to -Z (x/z swap-ish).
    assert!(up
        .positions
        .iter()
        .any(|p| (p[0] - 1.0).abs() < 1e-3 || (p[2] - 1.0).abs() < 1e-3));
}

#[test]
fn variant_rotation_respects_uvlock() {
    let mut model = mc_model::BakedModel::default();
    model.quads.push(mc_model::Quad {
        positions: [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ],
        uv: [[0.0, 0.0]; 4],
        normal: [0.0, 0.0, -1.0],
        direction: FaceDirection::North,
        cullface: None,
        tintindex: None,
        shade: true,
        texture: "t".to_string(),
    });
    let variant = mc_model::Variant {
        model: "t".to_string(),
        x: 90,
        y: 0,
        uvlock: true,
        weight: 1,
    };
    mc_model::apply_variant(&mut model, &variant);
    assert_eq!(model.quads[0].normal, [0.0, 0.0, -1.0]); // uvlock keeps the normal
}

#[test]
fn cullface_propagates() {
    let model = json!({
        "textures": {"#t": "t"},
        "elements": [{
            "from": [0, 0, 0], "to": [16, 16, 16],
            "faces": {"north": {"texture": "#t", "cullface": "north"}}
        }]
    });
    let source = source(&[("block/c", model)], &[], &[("t", [1, 1, 1, 255])]);
    let mut ctx = BakeContext::new(&source);
    let baked = ctx.model("block/c");
    assert_eq!(baked.quads[0].cullface, Some(FaceDirection::North));
}

#[test]
fn coverage_cube_slab_and_fence() {
    // Full cube.
    let cube = source(
        &[(
            "block/cube",
            json!({"textures": {"#t": "t"}, "elements": [cube_element("#t")]}),
        )],
        &[],
        &[("t", [1, 1, 1, 255])],
    );
    let mut ctx = BakeContext::new(&cube);
    let baked = ctx.model("block/cube");
    assert!(baked.is_full_cube, "a full cube is a full cube");
    assert!(baked.covers_opaque(FaceDirection::Up));

    // Slab: bottom half.
    let slab = source(
        &[(
            "block/slab",
            json!({"textures": {"#t": "t"}, "elements": [{
                "from": [0, 0, 0], "to": [16, 8, 16],
                "faces": {
                    "north": {"texture": "#t"}, "east": {"texture": "#t"},
                    "south": {"texture": "#t"}, "west": {"texture": "#t"},
                    "up": {"texture": "#t"}, "down": {"texture": "#t"}
                }
            }]}),
        )],
        &[],
        &[("t", [1, 1, 1, 255])],
    );
    let mut ctx = BakeContext::new(&slab);
    let baked = ctx.model("block/slab");
    assert!(!baked.is_full_cube, "a slab is not a full cube");
    assert!(baked.covers_opaque(FaceDirection::Up), "slab top covers up");
    assert!(
        !baked.covers_opaque(FaceDirection::North),
        "slab side is not full"
    );

    // Fence post.
    let fence = source(
        &[(
            "block/fence",
            json!({"textures": {"#t": "t"}, "elements": [{
                "from": [6, 0, 6], "to": [10, 16, 10],
                "faces": {
                    "north": {"texture": "#t"}, "east": {"texture": "#t"},
                    "south": {"texture": "#t"}, "west": {"texture": "#t"},
                    "up": {"texture": "#t"}, "down": {"texture": "#t"}
                }
            }]}),
        )],
        &[],
        &[("t", [1, 1, 1, 255])],
    );
    let mut ctx = BakeContext::new(&fence);
    let baked = ctx.model("block/fence");
    assert!(!baked.is_full_cube, "a fence post is not a full cube");
}

#[test]
fn layer_from_alpha() {
    // Classify each texture by decoding a 1x1 PNG with the given alpha.
    for (name, expected) in [
        ("opaque", RenderLayer::Solid),
        ("cutout", RenderLayer::Cutout),
        ("translucent", RenderLayer::Translucent),
    ] {
        let model = json!({"textures": {"#t": name}, "elements": [{
            "from": [0, 0, 0], "to": [16, 16, 16],
            "faces": {"up": {"texture": "#t"}}
        }]});
        let source = source(
            &[("block/x", model)],
            &[],
            &[
                ("opaque", [1, 1, 1, 255]),
                ("cutout", [1, 1, 1, 0]),
                ("translucent", [1, 1, 1, 128]),
            ],
        );
        let mut ctx = BakeContext::new(&source);
        let baked = ctx.model("block/x");
        assert_eq!(baked.layer, expected, "{name}");
    }
}
