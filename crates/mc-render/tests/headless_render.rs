//! Headless golden render: builds a tiny scene (one lit cube on a floor
//! slab), renders it offscreen, and compares it against a committed golden
//! image with a *tolerance* — a per-pixel channel threshold plus a maximum
//! number of differing pixels — instead of an exact checksum.
//!
//! Exact checksums are too strict across drivers: the same scene rasterises
//! with slightly different rounding on Intel, WARP and llvmpipe, so a
//! checksum flips on a single low bit. The tolerance below tolerates those
//! low-bit differences while still failing on a genuinely different image
//! (a shifted camera, a missing draw, a black frame).
//!
//! The golden is our own render of our own scene — no Mojang data.
//!
//! Skips with a message when the machine has no GPU adapter, so the suite
//! still passes on headless CI without pretending the renderer ran.

use glam::Vec3;
use image::RgbaImage;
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

/// A channel difference above this (0–255) counts a pixel as differing.
const PER_PIXEL_THRESHOLD: i32 = 8;
/// At most this many pixels may differ (about 2% of the frame).
const MAX_DIFFERING_PIXELS: usize = (WIDTH as usize * HEIGHT as usize) / 50;

fn golden_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/headless_scene.png")
}

fn solid_atlas() -> Atlas {
    let mut images = Vec::new();
    for (key, colour) in [
        ("stone", [140u8, 140, 140, 255]),
        ("grass_block_top", [90, 150, 60, 255]),
        ("grass_block_side", [110, 130, 70, 255]),
        ("dirt", [134, 96, 67, 255]),
        ("bedrock", [40, 40, 40, 255]),
    ] {
        let mut image = RgbaImage::new(16, 16);
        for pixel in image.pixels_mut() {
            *pixel = image::Rgba(colour);
        }
        images.push((key.to_string(), image));
    }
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

fn render_with(atlas: &Atlas, mesh: &mc_render::MeshData, camera: &Camera, cull: bool) -> Vec<u8> {
    let instance = wgpu::Instance::default();
    let (adapter, _) = mc_render::adapter::select(
        &instance,
        wgpu::Backends::all(),
        None,
        mc_render::adapter::Selection::PreferHardware,
    )
    .expect("adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("cull test"),
        required_features: wgpu::Features::empty(),
        required_limits: mc_render::adapter::request_limits(),
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        memory_hints: wgpu::MemoryHints::default(),
        trace: wgpu::Trace::Off,
    }))
    .expect("device");
    let mut renderer = mc_render::renderer::Renderer::new(
        device,
        queue,
        atlas,
        mc_render::renderer::RendererOptions {
            surface: None,
            width: 320,
            height: 200,
            format: mc_render::renderer::HEADLESS_FORMAT,
            present_mode: wgpu::PresentMode::Fifo,
        },
    );
    renderer.set_culling(cull);
    renderer.upload_mesh((0, 0), mesh);
    renderer.set_camera(camera);
    renderer.render_headless()
}

#[test]
fn culling_matches_no_culling_from_four_directions() {
    let Some(_adapter) = headless_adapter_name() else {
        eprintln!("skipping: no GPU adapter");
        return;
    };
    let (atlas, table, world, _camera) = scene();
    let mesh = mesh_chunk(&atlas, &table, &world, 0, 0);
    for yaw in [0.0f32, 90.0, 180.0, 270.0] {
        let mut camera = Camera::new(Vec3::new(8.0, -57.0, 24.0), 320.0 / 200.0);
        camera.yaw = yaw.to_radians();
        camera.pitch = -0.5;
        let off = render_with(&atlas, &mesh, &camera, false);
        let on = render_with(&atlas, &mesh, &camera, true);
        let mut differing = 0usize;
        for (a, b) in off
            .as_chunks::<4>()
            .0
            .iter()
            .zip(on.as_chunks::<4>().0.iter())
        {
            let max = (0..4)
                .map(|c| (i32::from(a[c]) - i32::from(b[c])).abs())
                .max()
                .unwrap();
            if max > 2 {
                differing += 1;
            }
        }
        assert_eq!(differing, 0, "yaw {yaw}: culling changed the image");
    }
}

#[test]
fn golden_render_matches_committed_image_within_tolerance() {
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

    // The scene must actually be drawn, not just cleared to sky: a tenth of
    // the frame should differ from the top-left sky pixel.
    let sky = &pixels[0..4];
    let drawn = frame.iter().filter(|p| *p != sky).count();
    assert!(
        drawn > (WIDTH * HEIGHT / 10) as usize,
        "expected geometry to cover a tenth of the frame, got {drawn} differing pixels"
    );

    let path = golden_path();
    if std::env::var_os("UPDATE_GOLDEN").is_some() || !path.exists() {
        let image = RgbaImage::from_raw(WIDTH, HEIGHT, pixels.clone()).expect("frame size");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("golden dir");
        }
        image.save(&path).expect("write golden");
        eprintln!("wrote golden image to {}", path.display());
        return;
    }

    let golden = image::open(&path)
        .unwrap_or_else(|e| panic!("cannot read golden {}: {e}", path.display()))
        .to_rgba8();
    assert_eq!(
        (golden.width(), golden.height()),
        (WIDTH, HEIGHT),
        "golden image dimensions changed; rerun with UPDATE_GOLDEN=1"
    );

    let mut differing = 0usize;
    for (actual, expected) in pixels.as_chunks::<4>().0.iter().zip(golden.pixels()) {
        let actual = actual.map(i32::from);
        let expected = expected.0.map(i32::from);
        let max_channel = (0..4)
            .map(|c| (actual[c] - expected[c]).abs())
            .max()
            .unwrap();
        if max_channel > PER_PIXEL_THRESHOLD {
            differing += 1;
        }
    }

    eprintln!("differing pixels: {differing} (threshold {PER_PIXEL_THRESHOLD})");
    assert!(
        differing <= MAX_DIFFERING_PIXELS,
        "{differing} pixels differ by more than {PER_PIXEL_THRESHOLD} per channel; \
         the frame drifted from the golden image (limit {MAX_DIFFERING_PIXELS}). \
         Rerun with UPDATE_GOLDEN=1 to accept a legitimate change."
    );
}
