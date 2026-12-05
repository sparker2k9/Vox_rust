//! Headless benchmark for the C1 report.
//!
//! Renders a procedural flat world at a given render distance entirely
//! offscreen (no window) and reports:
//!   - adapter / backend / device type,
//!   - mesh build time per chunk and per section,
//!   - approximate memory per loaded chunk (CPU data + GPU mesh),
//!   - steady-state frame time over N frames.
//!
//! Run it on the laptop with a working wgpu toolchain:
//!   cargo run -p mc-render --bin bench -- --render-distance 8 --frames 120
//!
//! It needs a real adapter; on a software-only machine it still runs but the
//! frame times are meaningless (and it says so).

use std::time::Instant;

use glam::Vec3;
use image::RgbaImage;
use mc_client_world::chunk::ClientChunk;
use mc_client_world::ClientWorld;
use mc_render::adapter::{self, Selection};
use mc_render::atlas::Atlas;
use mc_render::renderer::{Renderer, RendererOptions, HEADLESS_FORMAT};
use mc_render::{mesh_chunk, BlockTable, Camera};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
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

/// Builds one chunk of a flat world: bedrock, two dirt, grass, with a few
/// stone bumps so the mesher has interior faces to cull.
fn chunk(cx: i32, cz: i32) -> ClientChunk {
    let mut chunk = ClientChunk::empty(cx, cz);
    for x in 0..16 {
        for z in 0..16 {
            chunk.set_block(x, -64, z, BEDROCK);
            chunk.set_block(x, -63, z, GRASS);
            chunk.set_block(x, -62, z, GRASS);
            chunk.set_block(x, -61, z, GRASS);
        }
    }
    // A deterministic scatter of single blocks.
    for i in 0..16 {
        let x = (cx.wrapping_mul(7).wrapping_add(i * 13)) & 15;
        let z = (cz.wrapping_mul(11).wrapping_add(i * 7)) & 15;
        chunk.set_block(x, -60, z, STONE);
    }
    chunk
}

/// Rough per-chunk CPU memory: paletted containers + light + surfaces.
fn cpu_bytes(chunk: &ClientChunk) -> usize {
    let mut bytes = std::mem::size_of::<ClientChunk>();
    for section in &chunk.sections {
        // Worst-ish case per section: 4 KiB states + small biomes + 2 x 2 KiB light.
        bytes += 4096 + 256 + section.sky_light.len() + section.block_light.len();
        bytes += section.states.palette().len() * 4;
        bytes += section.biomes.palette().len() * 4;
    }
    bytes
}

fn mesh_bytes(mesh: &mc_render::MeshData) -> usize {
    let vertex = std::mem::size_of::<mc_render::Vertex>();
    (mesh.opaque.len() + mesh.transparent.len()) * vertex
        + (mesh.opaque_indices.len() + mesh.transparent_indices.len()) * 4
}

fn main() {
    let mut render_distance = 8i32;
    let mut frames = 120u32;
    let mut backend = None;
    let mut adapter_name = None;
    let mut horizontal = false;
    let mut cull = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--render-distance" => {
                render_distance = args.next().expect("value").parse().expect("number");
            }
            "--frames" => frames = args.next().expect("value").parse().expect("number"),
            "--backend" => backend = args.next(),
            "--adapter" => adapter_name = args.next(),
            "--horizontal" => horizontal = true,
            "--cull" => cull = true,
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
    }

    let backends = adapter::parse_backends(backend.as_deref());
    let instance = wgpu::Instance::new({
        let mut d = wgpu::InstanceDescriptor::new_without_display_handle();
        d.backends = backends;
        d
    });
    let selection = match adapter_name {
        Some(name) => Selection::ByName(name),
        None => Selection::PreferHardware,
    };
    let (adapter, report) =
        adapter::select(&instance, backends, None, selection).unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(1);
        });
    println!("adapter:     {}", report.name);
    println!("backend:     {:?}", report.backend);
    println!("device type: {:?}", report.device_type);
    println!("driver:      {}", report.driver_info);
    println!("software:    {}", report.is_software);
    if report.is_software {
        println!("WARNING: software adapter — frame times are not representative of a GPU.");
    }

    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("horizon-bench"),
        required_features: wgpu::Features::empty(),
        required_limits: adapter::request_limits(),
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        memory_hints: wgpu::MemoryHints::Performance,
        trace: wgpu::Trace::Off,
    }))
    .expect("device");

    let atlas = solid_atlas();
    let table = table();

    // Build the world and mesh every chunk, timing the mesher.
    let radius = render_distance;
    let mut world = ClientWorld::new(26_000, 1);
    let mut chunks = 0usize;
    let mut sections = 0usize;
    let mut cpu_total = 0usize;
    for cx in -radius..=radius {
        for cz in -radius..=radius {
            let c = chunk(cx, cz);
            cpu_total += cpu_bytes(&c);
            sections += c.sections.len();
            world.insert(c);
            chunks += 1;
        }
    }

    let mut meshes = Vec::new();
    let mesh_start = Instant::now();
    for cx in -radius..=radius {
        for cz in -radius..=radius {
            meshes.push(((cx, cz), mesh_chunk(&atlas, &table, &world, cx, cz)));
        }
    }
    let mesh_elapsed = mesh_start.elapsed();
    let mesh_total_bytes: usize = meshes.iter().map(|(_, m)| mesh_bytes(m)).sum();
    let quads: usize = meshes.iter().map(|(_, m)| m.quad_count()).sum();

    println!("\nworld:       {} chunks, radius {radius}", chunks);
    println!(
        "mesh build:  {:.2} ms total, {:.3} ms/chunk, {:.4} ms/section ({} sections)",
        mesh_elapsed.as_secs_f64() * 1000.0,
        mesh_elapsed.as_secs_f64() * 1000.0 / chunks as f64,
        mesh_elapsed.as_secs_f64() * 1000.0 / sections as f64,
        sections,
    );
    println!("geometry:    {quads} quads");
    println!(
        "memory/chunk: ~{:.1} KiB CPU (data) + {:.1} KiB GPU (mesh) = ~{:.1} KiB",
        cpu_total as f64 / chunks as f64 / 1024.0,
        mesh_total_bytes as f64 / chunks as f64 / 1024.0,
        (cpu_total + mesh_total_bytes) as f64 / chunks as f64 / 1024.0,
    );

    // Render frames offscreen (no readback) and time them.
    let mut camera = if horizontal {
        let mut camera = Camera::new(Vec3::new(8.0, -56.0, 4.0), WIDTH as f32 / HEIGHT as f32);
        camera.pitch = 0.0;
        camera
    } else {
        let mut camera = Camera::new(Vec3::new(8.0, -40.0, 8.0), WIDTH as f32 / HEIGHT as f32);
        camera.pitch = -1.2;
        camera
    };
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
    if cull {
        renderer.set_culling(true);
    }
    for ((cx, cz), mesh) in &meshes {
        renderer.upload_mesh((*cx, *cz), mesh);
    }
    renderer.set_camera(&camera);
    renderer.render(); // warm up
    let frame_start = Instant::now();
    for _ in 0..frames {
        renderer.render();
    }
    let frame_elapsed = frame_start.elapsed();
    println!(
        "\nframe time:  {:.3} ms/frame over {frames} frames ({:.1} fps) at {WIDTH}x{HEIGHT}, rd {render_distance}",
        frame_elapsed.as_secs_f64() * 1000.0 / frames as f64,
        frames as f64 / frame_elapsed.as_secs_f64(),
    );
    println!("last stats:  {:?}", renderer.stats);
}
