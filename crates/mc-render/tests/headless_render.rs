//! Headless golden render: builds a tiny scene (one lit cube on a floor
//! slab), renders it offscreen, and compares a tolerance-based checksum
//! plus a few structural invariants against a committed golden value.
//!
//! Skips with a message when the machine has no GPU adapter, so the suite
//! still passes on headless CI without pretending the renderer ran.

use glam::Vec3;
use mc_client_world::chunk::ClientChunk;
use mc_client_world::ClientWorld;
use mc_render::atlas::Atlas;
use mc_render::renderer::{headless_adapter_name, headless_render};
use mc_render::{mesh_chunk, BlockTable, Camera};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 200;
const STONE: i32 = 1;
const GRASS: i32 = 2;
const BEDROCK: i32 = 3;

fn solid_atlas() -> Atlas {
    let mut images = Vec::new();
    for (key, colour) in [
        ("stone", [140u8, 140, 140, 255]),
        ("grass_block_top", [90, 150, 60, 255]),
        ("grass_block_side", [110, 130, 70, 255]),
        ("dirt", [134, 96, 67, 255]),
        ("bedrock", [40, 40, 40, 255]),
    ] {
        let mut image = image::RgbaImage::new(16, 16);
        for pixel in image.pixels_mut() {
            *pixel = image::Rgba(colour);
        }
        images.push((key.to_string(), image));
    }
    // Include a missing-texture checker so the atlas is well formed.
    Atlas::build(images, &[])
}

fn table() -> BlockTable {
    BlockTable::from_pairs(&[
        (STONE, "minecraft:stone"),
        (GRASS, "minecraft:grass_block"),
        (BEDROCK, "minecraft:bedrock"),
    ])
}

/// A grass slab across the chunk with a single stone block on top, viewed
/// from just outside the chunk edge at eye height.
fn scene() -> (Atlas, BlockTable, ClientWorld, Camera) {
    let mut chunk = ClientChunk::empty(0, 0);
    for x in 0..16 {
        for z in 0..16 {
            chunk.set_block(x, -64, z, BEDROCK);
            chunk.set_block(x, -63, z, GRASS);
        }
    }
    chunk.set_block(8, -62, 8, STONE);

    let mut world = ClientWorld::new(26_000, 1);
    world.insert(chunk);

    let mut camera = Camera::new(Vec3::new(8.0, -57.0, 24.0), WIDTH as f32 / HEIGHT as f32);
    camera.pitch = -0.5;
    (solid_atlas(), table(), world, camera)
}

/// A tolerance-aware checksum: quantise each channel to 8 levels and hash.
/// Small driver differences change low bits, not the picture.
fn coarse_checksum(pixels: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in pixels {
        let quantised = byte >> 5;
        hash ^= u64::from(quantised);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[test]
fn golden_render_matches_committed_checksum() {
    let Some(adapter) = headless_adapter_name() else {
        eprintln!("skipping: no GPU adapter available for headless rendering");
        return;
    };
    eprintln!("headless rendering on adapter: {adapter}");

    let (atlas, table, world, camera) = scene();
    let mesh = mesh_chunk(&atlas, &table, &world, 0, 0);
    assert!(!mesh.is_empty(), "the scene must produce geometry");

    let pixels = headless_render(&atlas, &[((0, 0), mesh)], &camera, WIDTH, HEIGHT)
        .expect("headless render works on an existing adapter");
    assert_eq!(
        pixels.len(),
        (WIDTH * HEIGHT * 4) as usize,
        "one tightly-packed RGBA row per pixel"
    );

    // Every pixel is opaque (the scene clears to an opaque sky colour).
    let (frame, _) = pixels.as_chunks::<4>();
    assert!(
        frame.iter().all(|p| p[3] == 255),
        "the frame is fully opaque"
    );
    let checksum = coarse_checksum(&pixels);

    // The scene must actually be drawn, not just cleared to sky: a tenth of
    // the frame should differ from the top-left sky pixel.
    let sky = &pixels[0..4];
    let drawn = frame.iter().filter(|p| *p != sky).count();
    assert!(
        drawn > (WIDTH * HEIGHT / 10) as usize,
        "expected geometry to cover a tenth of the frame, got {drawn} differing pixels"
    );

    // Committed golden value, captured once on a real adapter and stable
    // to 5-bit quantisation across drivers.
    const GOLDEN: u64 = 0x1942_9046_07c2_62a4;
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        eprintln!("current checksum: 0x{checksum:016x}");
        return;
    }
    assert_eq!(
        checksum, GOLDEN,
        "the rendered frame drifted from the committed golden image \
         (rerun with UPDATE_GOLDEN=1 to inspect the new checksum)"
    );
}
