//! Regression test for the "zero view_proj" bug.
//!
//! The original code created the scene bind group in `Renderer::new`, before
//! `set_camera` wrote the camera uniform. The bug was blamed on that ordering
//! ("WARP zeroed the uniform"). This test disproves that: a bind group holds a
//! *handle* to the buffer, and queue writes are ordered, so an eagerly-created
//! bind group reads exactly the same bytes as a lazily-created one.
//!
//! It renders the same scene twice on the real adapter — once with the bind
//! group primed *before* `set_camera` (the original order) and once with the
//! lazy order — and asserts both draw geometry and agree within tolerance.
//!
//! See `docs/c1-limitations.md` for the full root-cause write-up.

use glam::Vec3;
use image::RgbaImage;
use mc_client_world::chunk::ClientChunk;
use mc_client_world::ClientWorld;
use mc_render::adapter::{self, Selection};
use mc_render::atlas::Atlas;
use mc_render::renderer::{Renderer, RendererOptions, HEADLESS_FORMAT};
use mc_render::{mesh_chunk, BlockTable, Camera};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 200;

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

fn scene() -> (Atlas, BlockTable, ClientWorld, Camera, mc_render::MeshData) {
    let mut chunk = ClientChunk::empty(0, 0);
    for x in 0..16 {
        for z in 0..16 {
            chunk.set_block(x, -64, z, 3); // bedrock
            chunk.set_block(x, -63, z, 2); // grass
        }
    }
    chunk.set_block(8, -62, 8, 1); // stone
    let mut world = ClientWorld::new(26_000, 1);
    world.insert(chunk);
    let mut camera = Camera::new(Vec3::new(8.0, -57.0, 24.0), WIDTH as f32 / HEIGHT as f32);
    camera.pitch = -0.5;
    let table = BlockTable::from_pairs(&[
        (1, "minecraft:stone"),
        (2, "minecraft:grass_block"),
        (3, "minecraft:bedrock"),
    ]);
    let atlas = solid_atlas();
    let mesh = mesh_chunk(&atlas, &table, &world, 0, 0);
    (atlas, table, world, camera, mesh)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Order {
    /// Bind group created before `set_camera` (the original ordering).
    Eager,
    /// Bind group created on first render, after `set_camera`.
    Lazy,
}

fn render(order: Order) -> Option<Vec<u8>> {
    let instance = wgpu::Instance::default();
    let (adapter, _report) = adapter::select(
        &instance,
        wgpu::Backends::all(),
        None,
        Selection::PreferHardware,
    )
    .ok()?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("bind group order test"),
        required_features: wgpu::Features::empty(),
        required_limits: adapter::request_limits(),
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        memory_hints: wgpu::MemoryHints::default(),
        trace: wgpu::Trace::Off,
    }))
    .ok()?;
    let (atlas, _table, _world, camera, mesh) = scene();
    let mut renderer = Renderer::new(
        device,
        queue,
        &atlas,
        RendererOptions {
            surface: None,
            width: WIDTH,
            height: HEIGHT,
            format: HEADLESS_FORMAT,
            present_mode: wgpu::PresentMode::Fifo,
        },
    );
    if order == Order::Eager {
        // Reproduce the original bug's ordering exactly: bind group first.
        renderer.prime_scene_bind_group();
    }
    renderer.set_camera(&camera);
    renderer.upload_mesh((0, 0), &mesh);
    Some(renderer.render_headless())
}

#[test]
fn eager_and_lazy_bind_group_order_both_render_the_scene() {
    let Some(eager) = render(Order::Eager) else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let lazy = render(Order::Lazy).expect("second device on the same adapter");

    let sky = &eager[0..4];
    let eager_drawn = eager
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| *p != sky)
        .count();
    let lazy_drawn = lazy.as_chunks::<4>().0.iter().filter(|p| *p != sky).count();

    // The eager (original) order must draw the scene, not a blank frame.
    assert!(
        eager_drawn > (WIDTH as usize * HEIGHT as usize) / 10,
        "the original eager bind-group order produced a blank frame \
         ({eager_drawn} differing pixels) — this is the bug"
    );
    assert!(
        lazy_drawn > (WIDTH as usize * HEIGHT as usize) / 10,
        "the lazy order drew only {lazy_drawn} pixels"
    );

    // Both orders must agree within a small per-pixel tolerance.
    let mut differing = 0usize;
    for (a, b) in eager
        .as_chunks::<4>()
        .0
        .iter()
        .zip(lazy.as_chunks::<4>().0.iter())
    {
        let max_channel = (0..4)
            .map(|c| (i32::from(a[c]) - i32::from(b[c])).abs())
            .max()
            .unwrap();
        if max_channel > 8 {
            differing += 1;
        }
    }
    assert!(
        differing <= (WIDTH as usize * HEIGHT as usize) / 50,
        "eager and lazy order differ in {differing} pixels; ordering should not matter"
    );
}
