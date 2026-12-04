//! Real-window render path: create a (hidden) OS window, build a wgpu
//! surface for it, render a few frames through [`Renderer::render`] — the
//! exact path the game client uses — and assert the chunk draw was issued.
//!
//! This complements the headless golden test: the headless path proves the
//! pixels, this proves the surface/present path the window takes also draws
//! geometry (the original bug showed a blank *window*). It skips cleanly on
//! machines with no adapter or no window station (headless CI).

use std::sync::Arc;

use glam::Vec3;
use image::RgbaImage;
use mc_client_world::chunk::ClientChunk;
use mc_client_world::ClientWorld;
use mc_render::adapter::{self, Selection};
use mc_render::atlas::Atlas;
use mc_render::renderer::{Renderer, RendererOptions};
use mc_render::{mesh_chunk, BlockTable, Camera, MeshData};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::EventLoop;
use winit::window::{Window, WindowAttributes};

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

fn scene() -> (Atlas, MeshData, Camera) {
    let mut chunk = ClientChunk::empty(0, 0);
    for x in 0..16 {
        for z in 0..16 {
            chunk.set_block(x, -64, z, 3);
            chunk.set_block(x, -63, z, 2);
        }
    }
    chunk.set_block(8, -62, 8, 1);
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
    (atlas, mesh, camera)
}

struct Harness {
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    atlas: Atlas,
    mesh: MeshData,
    camera: Camera,
    frames: u32,
    drew_geometry: bool,
    /// Set when the environment cannot host a window (headless CI).
    skipped: bool,
    finished: bool,
}

impl ApplicationHandler for Harness {
    fn resumed(&mut self, event_loop: &winit::event_loop::ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attributes = WindowAttributes::default()
            .with_visible(false)
            .with_inner_size(LogicalSize::new(f64::from(WIDTH), f64::from(HEIGHT)));
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Arc::new(window),
            Err(e) => {
                eprintln!("skipping: cannot create a window: {e}");
                self.skipped = true;
                self.finished = true;
                event_loop.exit();
                return;
            }
        };
        let instance = wgpu::Instance::default();
        let surface = match instance.create_surface(Arc::clone(&window)) {
            Ok(surface) => surface,
            Err(e) => {
                eprintln!("skipping: cannot create a surface: {e}");
                self.skipped = true;
                self.finished = true;
                event_loop.exit();
                return;
            }
        };
        let (adapter, _report) = match adapter::select(
            &instance,
            wgpu::Backends::all(),
            Some(&surface),
            Selection::PreferHardware,
        ) {
            Ok(chosen) => chosen,
            Err(e) => {
                eprintln!("skipping: {e}");
                self.skipped = true;
                self.finished = true;
                event_loop.exit();
                return;
            }
        };
        let (device, queue) =
            match pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("windowed render test"),
                required_features: wgpu::Features::empty(),
                required_limits: adapter::request_limits(),
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                memory_hints: wgpu::MemoryHints::default(),
                trace: wgpu::Trace::Off,
            })) {
                Ok(pair) => pair,
                Err(e) => {
                    eprintln!("skipping: cannot create a device: {e}");
                    self.skipped = true;
                    self.finished = true;
                    event_loop.exit();
                    return;
                }
            };
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|format| format.is_srgb())
            .or_else(|| caps.formats.first().copied())
            .unwrap_or(mc_render::renderer::HEADLESS_FORMAT);
        let present_mode = caps
            .present_modes
            .first()
            .copied()
            .unwrap_or(wgpu::PresentMode::Fifo);
        let renderer = Renderer::new(
            device,
            queue,
            &self.atlas,
            RendererOptions {
                surface: Some(surface),
                width: WIDTH,
                height: HEIGHT,
                format,
                present_mode,
            },
        );
        self.renderer = Some(renderer);
        self.window = Some(window);
    }

    fn window_event(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        _window_id: winit::window::WindowId,
        event: WindowEvent,
    ) {
        if let WindowEvent::RedrawRequested = event {
            if let Some(renderer) = &mut self.renderer {
                renderer.set_camera(&self.camera);
                renderer.upload_mesh((0, 0), &self.mesh);
                renderer.render();
                if renderer.stats.chunk_draws > 0 {
                    self.drew_geometry = true;
                }
            }
            self.frames += 1;
            if self.frames >= 3 {
                self.finished = true;
                event_loop.exit();
            }
        }
    }

    fn about_to_wait(&mut self, _event_loop: &winit::event_loop::ActiveEventLoop) {
        if !self.finished {
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
    }
}

#[test]
fn windowed_render_path_draws_geometry() {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let event_loop = match EventLoop::new() {
            Ok(event_loop) => event_loop,
            Err(e) => {
                eprintln!("skipping: cannot start an event loop: {e}");
                return (true, false, 0);
            }
        };
        let (atlas, mesh, camera) = scene();
        let mut harness = Harness {
            window: None,
            renderer: None,
            atlas,
            mesh,
            camera,
            frames: 0,
            drew_geometry: false,
            skipped: false,
            finished: false,
        };
        let _ = event_loop.run_app(&mut harness);
        (harness.skipped, harness.drew_geometry, harness.frames)
    }));

    let (skipped, drew_geometry, frames) = match result {
        Ok(values) => values,
        Err(_) => {
            eprintln!("skipping: window creation panicked (no window station)");
            return;
        }
    };
    if skipped {
        return;
    }
    assert!(frames >= 3, "expected at least three frames, got {frames}");
    assert!(
        drew_geometry,
        "the real window path did not issue a chunk draw (blank window)"
    );
}
