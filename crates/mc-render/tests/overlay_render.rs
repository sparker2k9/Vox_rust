//! The debug overlay must actually rasterize: `prepare_overlay` writes a
//! uniform and a glyph texture, and the overlay pass binds both.

use glam::Vec3;
use mc_render::atlas::Atlas;
use mc_render::renderer::{Renderer, RendererOptions, HEADLESS_FORMAT};
use mc_render::Camera;

#[test]
fn overlay_draws_pixels() {
    let Some(_) = mc_render::renderer::headless_adapter_name() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: None,
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::downlevel_defaults(),
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        memory_hints: wgpu::MemoryHints::default(),
        trace: wgpu::Trace::Off,
    }))
    .unwrap();
    let mut renderer = Renderer::new(
        device,
        queue,
        &Atlas::placeholder(),
        RendererOptions {
            surface: None,
            width: 256,
            height: 128,
            format: HEADLESS_FORMAT,
            present_mode: wgpu::PresentMode::Fifo,
        },
    );
    renderer.set_camera(&Camera::new(Vec3::ZERO, 2.0));

    // No chunks: the frame is pure sky until the overlay draws.
    let empty = renderer.render_headless();
    let sky = &empty[0..4];

    renderer.prepare_overlay(&["FPS 60".to_string(), "XYZ 1 2 3".to_string()]);
    let with_overlay = renderer.render_headless();

    let changed = with_overlay
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| *p != sky)
        .count();
    eprintln!("overlay changed {changed} pixels");
    assert!(
        changed > 20,
        "the overlay should draw text pixels, changed {changed}"
    );
}
