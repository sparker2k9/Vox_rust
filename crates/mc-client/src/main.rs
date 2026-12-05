//! `horizon-client` — a first-person client for the Horizon server.
//!
//! It connects with the same login/configuration/play state machine the
//! vanilla protocol uses, decodes chunk packets, meshes chunks on worker
//! threads, renders them with wgpu, and lets the player fly around with
//! mouse look, dig and place blocks.
//!
//! Nothing from the game ships with this binary: textures are read from
//! the user's own vanilla installation at runtime, and all game data comes
//! from the data-generator reports in the cache directory.

mod meshpool;
mod net;
mod player;

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::{DVec3, IVec3};
use mc_client_net::JoinOptions;
use mc_client_world::chunk::ClientChunk;
use mc_client_world::ClientWorld;
use mc_data::DataRegistry;
use mc_protocol::play::PlayerPositionSync;
use mc_protocol::version::{discover_strict, resolve_minecraft_dir};
use mc_render::renderer::{Renderer, RendererOptions};
use mc_render::{Atlas, BlockTable, Camera};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{DeviceEvent, DeviceId, ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowId};

use meshpool::MeshPool;
use net::{NetCommand, NetEvent, NetHandle};
use player::{Keys, Player};

/// Eye height above the player's feet, matching the server's reach checks.
const EYE_HEIGHT: f64 = 1.62;

const USAGE: &str = "\
horizon-client — first-person client for the Horizon server (Milestone C1)

Usage: horizon-client [options]

Options:
  --server <HOST:PORT>   Server to join (default 127.0.0.1:25565)
  --username <NAME>      Player name (default Horizon)
  --view-distance <N>    Requested view distance (2-32, default 8)
  --fov <DEGREES>        Vertical field of view (default 70)
  --backend <NAME>       Graphics backend: dx12, vulkan, gl, metal, all
                         (default all compiled-in backends)
  --adapter <NAME>       Use the adapter whose name contains NAME
                         (case-insensitive; e.g. --adapter 'Intel UHD')
  --present <MODE>       fifo (default), mailbox, or immediate
  --bench-flight         Fly a scripted 30 s route, then print frame stats
  --minecraft-dir <DIR>  Path to the .minecraft directory
  --reports <DIR>        Data-generator reports directory
                         (default cache/data-generator/reports)
  --version-id <ID>      Vanilla version folder to read textures from (default 26.3)
  --help                 Show this help

Textures are loaded from the installed vanilla client jar at runtime and
are never copied into the repository.

Controls:
  Mouse           look around (click to capture the pointer, Esc to release)
  W A S D         fly horizontally
  Space / Shift   fly up / down
  Ctrl            sprint
  Left click      break the targeted block
  Right click     place the held block
  1-9             select a hotbar slot
  F3              toggle the debug overlay
  Esc             release the pointer; press again to quit
";

/// The window/renderer plus the client-side game state.
struct App {
    atlas: Arc<Atlas>,
    table: Arc<BlockTable>,
    events: Receiver<NetEvent>,
    net: Option<NetHandle>,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    camera: Camera,
    world: ClientWorld,
    pool: MeshPool,
    player: Player,
    keys: Keys,
    dirty: BTreeSet<(i32, i32)>,
    pending_upload: HashSet<(i32, i32)>,
    pointer_locked: bool,
    show_overlay: bool,
    disconnect_reason: Option<String>,
    backend: Option<String>,
    adapter: Option<String>,
    last_frame: Instant,
    tick_accumulator: Duration,
    fps_window_start: Instant,
    fps_frames: u32,
    fps: f32,
    last_sent_tick: Instant,
    meshed_total: u64,
    app_start: Instant,
    first_frame_logged: bool,
    present: Option<String>,
    bench_flight: bool,
    bench_start: Option<Instant>,
    bench_done: bool,
    frame_ms: Vec<f64>,
    acc_input: f64,
    acc_mesh: f64,
    acc_overlay: f64,
    acc_render: f64,
    width: u32,
    height: u32,
    overlay_last: Option<Instant>,
}

impl App {
    fn new(args: Args, atlas: Arc<Atlas>, table: Arc<BlockTable>, total_states: usize) -> App {
        let options = JoinOptions {
            server: args.server.clone(),
            username: args.username.clone(),
            view_distance: args.view_distance,
            locale: "en_us".to_string(),
        };
        let (event_tx, event_rx) = std::sync::mpsc::channel();
        let net = match net::spawn(options, total_states, event_tx) {
            Ok(handle) => Some(handle),
            Err(e) => {
                tracing::error!(error = %e, "cannot start the network thread");
                None
            }
        };
        let threads = std::thread::available_parallelism()
            .map(|count| (count.get() / 2).clamp(1, 4))
            .unwrap_or(2);
        let pool = MeshPool::new(Arc::clone(&atlas), Arc::clone(&table), threads);
        let mut camera = Camera::new(glam::Vec3::ZERO, 16.0 / 9.0);
        camera.fov_y = args.fov;
        App {
            world: ClientWorld::new(total_states, args.view_distance as i32),
            camera,
            player: Player::new(DVec3::new(0.5, 64.0, 0.5)),
            atlas,
            table,
            events: event_rx,
            net,
            window: None,
            renderer: None,
            pool,
            keys: Keys::default(),
            dirty: BTreeSet::new(),
            pending_upload: HashSet::new(),
            pointer_locked: false,
            show_overlay: true,
            disconnect_reason: None,
            backend: args.backend.clone(),
            adapter: args.adapter.clone(),
            last_frame: Instant::now(),
            tick_accumulator: Duration::ZERO,
            fps_window_start: Instant::now(),
            fps_frames: 0,
            fps: 0.0,
            last_sent_tick: Instant::now(),
            meshed_total: 0,
            app_start: Instant::now(),
            first_frame_logged: false,
            present: args.present.clone(),
            bench_flight: args.bench_flight,
            bench_start: None,
            bench_done: false,
            frame_ms: Vec::new(),
            acc_input: 0.0,
            acc_mesh: 0.0,
            acc_overlay: 0.0,
            acc_render: 0.0,
            width: args.width,
            height: args.height,
            overlay_last: None,
        }
    }

    /// Builds the wgpu renderer for a freshly created window.
    fn build_renderer(&mut self, window: Arc<Window>) -> Result<(), String> {
        let t0 = Instant::now();
        let size = window.inner_size();
        let width = size.width.max(1);
        let height = size.height.max(1);
        let backends = mc_render::adapter::parse_backends(self.backend.as_deref());
        let mut instance_desc = wgpu::InstanceDescriptor::new_without_display_handle();
        instance_desc.backends = backends;
        let instance = wgpu::Instance::new(instance_desc);
        let surface = instance
            .create_surface(Arc::clone(&window))
            .map_err(|e| format!("cannot create a drawing surface: {e}"))?;
        tracing::info!(
            elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0,
            "surface created"
        );
        let selection = match &self.adapter {
            Some(name) => mc_render::adapter::Selection::ByName(name.clone()),
            None => mc_render::adapter::Selection::PreferHardware,
        };
        let (adapter, report) =
            mc_render::adapter::select(&instance, backends, Some(&surface), selection)?;
        tracing::info!(
            adapter = %report.name,
            backend = ?report.backend,
            device_type = ?report.device_type,
            driver = %report.driver_info,
            software = report.is_software,
            elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0,
            "GPU adapter selected"
        );
        if report.is_software {
            tracing::warn!(
                adapter = %report.name,
                "using a software (CPU) adapter; rendering will be very slow"
            );
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("horizon client device"),
            required_features: wgpu::Features::empty(),
            required_limits: mc_render::adapter::request_limits(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .map_err(|e| format!("cannot create a GPU device: {e}"))?;
        tracing::info!(
            elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0,
            "GPU device created"
        );
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|format| format.is_srgb())
            .or_else(|| caps.formats.first().copied())
            .ok_or("the drawing surface reports no supported formats")?;
        let requested = match self.present.as_deref() {
            Some("mailbox") => Some(wgpu::PresentMode::Mailbox),
            Some("immediate") => Some(wgpu::PresentMode::Immediate),
            _ => Some(wgpu::PresentMode::Fifo),
        };
        let present_mode = requested
            .filter(|mode| caps.present_modes.contains(mode))
            .or_else(|| {
                if requested.is_some() {
                    tracing::warn!(requested = ?requested, supported = ?caps.present_modes, "requested present mode is not supported; falling back");
                }
                caps.present_modes.first().copied()
            })
            .unwrap_or(wgpu::PresentMode::Fifo);
        tracing::info!(supported = ?caps.present_modes, selected = ?present_mode, "present mode");

        // Present the sky immediately so the window is not blank while the
        // (slow, ~4 s) shader/pipeline compilation runs.
        let sky_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width,
            height,
            present_mode,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: Vec::new(),
            color_space: wgpu::SurfaceColorSpace::Srgb,
        };
        surface.configure(&device, &sky_config);
        if let wgpu::CurrentSurfaceTexture::Success(frame) = surface.get_current_texture() {
            let view = frame
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default());
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("sky frame"),
            });
            {
                let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("sky pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: 0.55,
                                g: 0.70,
                                b: 1.0,
                                a: 1.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
            }
            queue.submit([encoder.finish()]);
            queue.present(frame);
            tracing::info!("sky shown; compiling pipelines");
        }

        let renderer = Renderer::new(
            device,
            queue,
            &self.atlas,
            RendererOptions {
                surface: Some(surface),
                width,
                height,
                format,
                present_mode,
            },
        );
        tracing::info!(
            width,
            height,
            ?format,
            elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0,
            "renderer ready (pipelines created)"
        );
        self.camera.set_aspect(width as f32 / height as f32);
        self.renderer = Some(renderer);
        Ok(())
    }

    fn request_lock(&mut self) {
        let Some(window) = &self.window else { return };
        let grabbed = window.set_cursor_grab(CursorGrabMode::Locked).is_ok()
            || window.set_cursor_grab(CursorGrabMode::Confined).is_ok();
        window.set_cursor_visible(false);
        self.pointer_locked = grabbed;
        if !grabbed {
            tracing::warn!("pointer capture is not available; using focus-only mouse look");
        }
    }

    fn release_lock(&mut self) {
        if let Some(window) = &self.window {
            let _ = window.set_cursor_grab(CursorGrabMode::None);
            window.set_cursor_visible(true);
        }
        self.pointer_locked = false;
    }

    /// Rebuilds the camera from the player each frame.
    ///
    /// The player position is the feet; the camera rides at eye height, so
    /// without the offset the view sits exactly on the ground surface and
    /// the terrain renders edge-on (invisible).
    fn sync_camera(&mut self) {
        self.camera.position = (self.player.position + DVec3::new(0.0, EYE_HEIGHT, 0.0)).as_vec3();
        // The camera and the player share the same forward convention
        // (yaw 0 faces -Z, positive yaw turns toward -X), so the camera yaw
        // must equal the player yaw. Negating it made the rendered view — and
        // the dig/place ray, which uses player.forward() — point opposite to
        // movement (W went backward, blocks could not be targeted).
        self.camera.yaw = self.player.yaw.to_radians();
        self.camera.pitch = self.player.pitch.to_radians();
    }

    /// Applies one network event to the world and the meshing queue.
    fn handle_net_event(&mut self, event: NetEvent) {
        match event {
            NetEvent::Joined(login) => {
                tracing::info!(
                    entity_id = login.entity_id,
                    view_distance = login.view_distance,
                    dimension = %login.dimension_name,
                    game_mode = login.game_mode,
                    "joined the world"
                );
                self.world.view_distance = login.view_distance;
            }
            NetEvent::Chunk(chunk) => {
                self.adopt_chunk(chunk);
            }
            NetEvent::Forget { x, z } => {
                if self.world.unload(x, z) {
                    self.pool.forget((x, z));
                    if let Some(renderer) = &mut self.renderer {
                        renderer.remove_mesh((x, z));
                    }
                    self.mark_dirty(x, z);
                }
            }
            NetEvent::BlockUpdate(body) => {
                match mc_client_world::update::decode_block_update(&body) {
                    Ok(edit) => {
                        let key = (edit.x >> 4, edit.z >> 4);
                        if self.world.set_block(edit.x, edit.y, edit.z, edit.state) {
                            self.mark_dirty(key.0, key.1);
                        }
                    }
                    Err(e) => tracing::warn!(error = %e, "malformed block update"),
                }
            }
            NetEvent::SectionBlocks(body) => {
                match mc_client_world::update::decode_section_blocks(&body) {
                    Ok(edits) => {
                        let mut touched = BTreeSet::new();
                        for edit in edits {
                            if self.world.set_block(edit.x, edit.y, edit.z, edit.state) {
                                touched.insert((edit.x >> 4, edit.z >> 4));
                            }
                        }
                        for (x, z) in touched {
                            self.mark_dirty(x, z);
                        }
                    }
                    Err(e) => tracing::warn!(error = %e, "malformed section blocks update"),
                }
            }
            NetEvent::Teleport(sync) => {
                self.apply_teleport(*sync);
            }
            NetEvent::CenterChunk { x, z } => {
                self.world.center = (x, z);
                tracing::debug!(x, z, "chunk centre updated");
            }
            NetEvent::HeldSlot(slot) => {
                tracing::debug!(slot, "server changed the held slot");
            }
            NetEvent::Disconnected(reason) => {
                tracing::info!(reason = %reason, "disconnected");
                self.disconnect_reason = Some(reason);
            }
        }
    }

    /// Inserts a chunk, marks it and its neighbours dirty, and queues
    /// meshes. Marking neighbours is what removes border faces whichever
    /// chunk arrives first.
    fn adopt_chunk(&mut self, chunk: Arc<ClientChunk>) {
        let key = (chunk.x, chunk.z);
        if self.world.is_empty() {
            tracing::info!(x = key.0, z = key.1, "first chunk adopted");
        }
        self.world.insert_shared(chunk);
        self.mark_dirty(key.0, key.1);
        self.mark_dirty(key.0 - 1, key.1);
        self.mark_dirty(key.0 + 1, key.1);
        self.mark_dirty(key.0, key.1 - 1);
        self.mark_dirty(key.0, key.1 + 1);
    }

    fn mark_dirty(&mut self, x: i32, z: i32) {
        self.dirty.insert((x, z));
    }

    fn apply_teleport(&mut self, sync: PlayerPositionSync) {
        tracing::info!(
            teleport_id = sync.teleport_id,
            x = sync.x,
            y = sync.y,
            z = sync.z,
            "teleported; confirming"
        );
        self.player
            .teleport(DVec3::new(sync.x, sync.y, sync.z), sync.yaw, sync.pitch);
        tracing::info!(
            x = sync.x,
            y = sync.y,
            z = sync.z,
            "player position adopted"
        );
        if let Some(net) = &self.net {
            net.send(NetCommand::ConfirmTeleport(Box::new(sync)));
        }
    }

    /// Hands dirty chunks to the mesh workers, bounded so the queue never
    /// grows without bound when chunks arrive in a burst.
    fn dispatch_meshes(&mut self) {
        let limit = 64usize;
        while self.pool.queued() < limit {
            let Some(key) = self.dirty.pop_first() else {
                break;
            };
            if self.world.get(key.0, key.1).is_none() {
                continue;
            }
            let hood = mc_render::Neighbourhood::snapshot(&self.world, key.0, key.1);
            self.pool.submit(hood, key);
            self.pending_upload.insert(key);
        }
    }

    /// Uploads finished meshes and drops stale uploads for unloaded chunks.
    fn upload_meshes(&mut self) {
        let ready = self.pool.poll();
        if ready.is_empty() {
            return;
        }
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        for (key, mesh) in ready {
            if self.meshed_total == 0 {
                tracing::info!(
                    x = key.0,
                    z = key.1,
                    quads = mesh.quad_count(),
                    "first mesh uploaded"
                );
            }
            renderer.upload_mesh(key, &mesh);
            self.meshed_total += 1;
        }
    }

    fn tick(&mut self, dt: Duration) {
        if dt.is_zero() {
            return;
        }
        self.player.tick(self.keys, dt.as_secs_f64());
        if self.player.needs_update() {
            self.player.mark_sent();
            if let Some(net) = &self.net {
                net.send(NetCommand::Tick {
                    x: self.player.position.x,
                    y: self.player.position.y,
                    z: self.player.position.z,
                    yaw: self.player.yaw,
                    pitch: self.player.pitch,
                    moved: true,
                });
            }
        }
        self.last_sent_tick = Instant::now();
    }

    /// Casts a ray from the eye along the view direction for the selection
    /// outline, dig and place.
    fn targeted_block(&self) -> Option<mc_render::RayHit> {
        let eye = self.player.position + DVec3::new(0.0, EYE_HEIGHT, 0.0);
        mc_render::raycast::cast(
            &self.table,
            |x, y, z| self.world.block(x, y, z),
            eye.as_vec3(),
            self.player.forward(),
            5.0,
        )
    }

    fn dig(&mut self) {
        let Some(hit) = self.targeted_block() else {
            return;
        };
        tracing::info!(
            x = hit.block.x,
            y = hit.block.y,
            z = hit.block.z,
            face = hit.face,
            "digging"
        );
        if let Some(net) = &self.net {
            net.send(NetCommand::Dig {
                x: hit.block.x,
                y: hit.block.y,
                z: hit.block.z,
                face: i32::from(hit.face),
            });
        }
    }

    fn place(&mut self) {
        let Some(hit) = self.targeted_block() else {
            return;
        };
        tracing::info!(
            x = hit.block.x,
            y = hit.block.y,
            z = hit.block.z,
            face = hit.face,
            "placing"
        );
        if let Some(net) = &self.net {
            net.send(NetCommand::Place {
                x: hit.block.x,
                y: hit.block.y,
                z: hit.block.z,
                face: i32::from(hit.face),
                cursor: [hit.cursor.x, hit.cursor.y, hit.cursor.z],
            });
        }
    }

    fn overlay_lines(&self, triangles: u32, draw_calls: u32) -> Vec<String> {
        let mut lines = vec![
            format!(
                "FPS {}  frame {:.2}ms",
                self.fps.round() as i32,
                if self.fps > 0.0 {
                    1000.0 / self.fps
                } else {
                    0.0
                }
            ),
            format!(
                "XYZ {:.2} {:.2} {:.2}",
                self.player.position.x, self.player.position.y, self.player.position.z
            ),
            format!(
                "chunk {} {}  face {} {}",
                (self.player.position.x.floor() as i32) >> 4,
                (self.player.position.z.floor() as i32) >> 4,
                self.player.yaw.round() as i32,
                self.player.pitch.round() as i32
            ),
            format!(
                "loaded {} chunks  meshes queued {}",
                self.world.len(),
                self.pool.queued()
            ),
            format!("draws {}  triangles {}", draw_calls, triangles),
        ];
        if let Some(reason) = &self.disconnect_reason {
            lines.push(format!("disconnected: {reason}"));
        }
        lines
    }

    fn draw(&mut self) {
        let Some(window) = self.window.clone() else {
            return;
        };
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let frame_start = Instant::now();
        if self.bench_flight {
            self.update_bench_flight();
        }
        self.sync_camera();

        // Network events first: they decide what has to be meshed.
        let t0 = Instant::now();
        let events: Vec<NetEvent> = self.events.try_iter().collect();
        for event in events {
            self.handle_net_event(event);
        }
        let t1 = Instant::now();
        self.dispatch_meshes();
        self.upload_meshes();
        let t2 = Instant::now();

        let outline = self.targeted_block().map(|hit| hit.block);
        let (triangles, draw_calls) = self
            .renderer
            .as_ref()
            .map(|r| (r.stats.triangles, r.stats.draw_calls))
            .unwrap_or((0, 0));
        // Rebuild the overlay texture at most ~5 Hz: it reallocates a
        // full-resolution RGBA buffer and re-uploads it every time.
        let refresh_overlay = self
            .overlay_last
            .map(|t| t.elapsed() >= Duration::from_millis(200))
            .unwrap_or(true);
        let overlay_lines = if refresh_overlay {
            Some(if self.show_overlay {
                self.overlay_lines(triangles, draw_calls)
            } else {
                vec![" ".to_string()]
            })
        } else {
            None
        };
        let t3 = Instant::now();

        {
            let Some(renderer) = &mut self.renderer else {
                return;
            };
            renderer.set_camera(&self.camera);
            renderer.set_outline(outline);
            if let Some(lines) = &overlay_lines {
                renderer.prepare_overlay(lines);
            }
            renderer.render();
        }
        let t4 = Instant::now();
        if overlay_lines.is_some() {
            self.overlay_last = Some(Instant::now());
        }

        let ms = |a: Instant, b: Instant| b.saturating_duration_since(a).as_secs_f64() * 1000.0;
        self.acc_input += ms(t0, t1);
        self.acc_mesh += ms(t1, t2);
        self.acc_overlay += ms(t2, t3);
        self.acc_render += ms(t3, t4);
        self.frame_ms.push(ms(frame_start, t4));

        if !self.first_frame_logged {
            self.first_frame_logged = true;
            tracing::info!(
                elapsed_ms = self.app_start.elapsed().as_secs_f64() * 1000.0,
                "first frame drawn"
            );
        }

        if self.bench_flight && !self.bench_done {
            if let Some(start) = self.bench_start {
                if start.elapsed() >= Duration::from_secs(30) {
                    self.print_bench();
                    self.bench_done = true;
                    std::process::exit(0);
                }
            }
        }
    }

    /// Scripted circular flight for `--bench-flight`.
    fn update_bench_flight(&mut self) {
        let Some(start) = self.bench_start else {
            return;
        };
        let t = start.elapsed().as_secs_f64();
        let ang = t * 0.3;
        let radius = 28.0;
        self.player.position =
            DVec3::new(8.0 + radius * ang.cos(), -48.0, 8.0 + radius * ang.sin());
        self.player.yaw = ang.to_degrees() as f32;
        self.player.pitch = -8.0;
    }

    fn print_bench(&self) {
        let mut sorted = self.frame_ms.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).expect("finite"));
        let percentile = |q: f64| sorted[((sorted.len() - 1) as f64 * q) as usize];
        let frames = sorted.len().max(1) as f64;
        let avg = |total: f64| total / frames;
        tracing::info!(
            frames = sorted.len(),
            fps = frames / 30.0,
            p50_ms = percentile(0.50),
            p95_ms = percentile(0.95),
            p99_ms = percentile(0.99),
            "bench flight: frame time"
        );
        tracing::info!(
            input_ms = avg(self.acc_input),
            mesh_ms = avg(self.acc_mesh),
            overlay_ms = avg(self.acc_overlay),
            render_ms = avg(self.acc_render),
            "bench flight: cpu breakdown per frame (ms)"
        );
    }

    /// Advances the fixed-rate ticker by the elapsed time.
    fn run_ticks(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last_frame);
        self.last_frame = now;
        // A long stall (window drag, breakpoint) must not fast-forward the
        // player through a hundred ticks.
        self.tick_accumulator += elapsed.min(Duration::from_millis(250));
        const TICK: Duration = Duration::from_millis(50);
        let mut ticks = 0;
        while self.tick_accumulator >= TICK && ticks < 5 {
            self.tick_accumulator -= TICK;
            self.tick(TICK);
            ticks += 1;
        }
        self.fps_frames += 1;
        let window = now.saturating_duration_since(self.fps_window_start);
        if window >= Duration::from_millis(500) {
            self.fps = self.fps_frames as f32 / window.as_secs_f32();
            self.fps_frames = 0;
            self.fps_window_start = now;
            if let Some(renderer) = &self.renderer {
                tracing::info!(
                    fps = self.fps,
                    draws = renderer.stats.draw_calls,
                    chunk_draws = renderer.stats.chunk_draws,
                    triangles = renderer.stats.triangles,
                    loaded = self.world.len(),
                    queued = self.pool.queued(),
                    cam = ?self.camera.position,
                    "frame stats"
                );
            }
        }
    }

    fn set_key(&mut self, code: KeyCode, pressed: bool) -> bool {
        let keys = &mut self.keys;
        match code {
            KeyCode::KeyW => keys.forward = pressed,
            KeyCode::KeyS => keys.back = pressed,
            KeyCode::KeyA => keys.left = pressed,
            KeyCode::KeyD => keys.right = pressed,
            KeyCode::Space => keys.up = pressed,
            KeyCode::ShiftLeft | KeyCode::ShiftRight => keys.down = pressed,
            KeyCode::ControlLeft | KeyCode::ControlRight => keys.sprint = pressed,
            _ => return false,
        }
        true
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attributes = Window::default_attributes()
            .with_title("Horizon 26.3")
            .with_inner_size(LogicalSize::new(
                f64::from(self.width),
                f64::from(self.height),
            ))
            .with_resizable(true);
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Arc::new(window),
            Err(e) => {
                tracing::error!(error = %e, "cannot create the game window");
                event_loop.exit();
                return;
            }
        };
        if let Err(e) = self.build_renderer(Arc::clone(&window)) {
            tracing::error!("{e}");
            self.disconnect_reason = Some(e);
            event_loop.exit();
            return;
        }
        self.window = Some(window);
        self.last_frame = Instant::now();
        if self.bench_flight {
            self.bench_start = Some(Instant::now());
        }
        self.request_lock();
        // Adopt any chunks that arrived while the window/renderer were being
        // created, so the first frame has geometry and the queued network
        // events are not all processed in one long first draw.
        let events: Vec<NetEvent> = self.events.try_iter().collect();
        for event in events {
            self.handle_net_event(event);
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(size.width, size.height);
                    let (width, height) = renderer.size();
                    self.camera.set_aspect(width as f32 / height as f32);
                }
            }
            WindowEvent::Focused(false) => {
                self.keys = Keys::default();
                self.release_lock();
            }
            WindowEvent::Focused(true) => {
                // Re-acquire the pointer after alt-tab or a focus click.
                if !self.pointer_locked {
                    self.request_lock();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } => {
                // Grab the pointer on the first click, but still act on the
                // click so a failed grab never swallows input.
                if !self.pointer_locked {
                    self.request_lock();
                }
                if button == MouseButton::Left {
                    self.dig();
                } else if button == MouseButton::Right {
                    self.place();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let pressed = event.state == ElementState::Pressed;
                if let PhysicalKey::Code(code) = event.physical_key {
                    if code == KeyCode::Escape && pressed {
                        if self.pointer_locked {
                            self.release_lock();
                        } else {
                            event_loop.exit();
                        }
                        return;
                    }
                    if code == KeyCode::F3 && pressed {
                        self.show_overlay = !self.show_overlay;
                        return;
                    }
                    if pressed {
                        if let Some(slot) = digit_slot(code) {
                            if let Some(net) = &self.net {
                                net.send(NetCommand::SetHeldSlot(slot));
                            }
                            return;
                        }
                    }
                    self.set_key(code, pressed);
                }
            }
            WindowEvent::RedrawRequested => {
                let now = Instant::now();
                self.run_ticks(now);
                self.draw();
            }
            _ => {}
        }
    }

    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: DeviceId,
        event: DeviceEvent,
    ) {
        if !self.pointer_locked {
            return;
        }
        if let DeviceEvent::MouseMotion { delta } = event {
            self.player.look(delta.0, delta.1);
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.release_lock();
        self.net = None;
    }
}

/// Maps number keys 1–9 to hotbar slots 0–8.
fn digit_slot(code: KeyCode) -> Option<i32> {
    match code {
        KeyCode::Digit1 => Some(0),
        KeyCode::Digit2 => Some(1),
        KeyCode::Digit3 => Some(2),
        KeyCode::Digit4 => Some(3),
        KeyCode::Digit5 => Some(4),
        KeyCode::Digit6 => Some(5),
        KeyCode::Digit7 => Some(6),
        KeyCode::Digit8 => Some(7),
        KeyCode::Digit9 => Some(8),
        _ => None,
    }
}

/// Command-line options.
struct Args {
    server: String,
    username: String,
    view_distance: i8,
    fov: f32,
    backend: Option<String>,
    adapter: Option<String>,
    present: Option<String>,
    bench_flight: bool,
    width: u32,
    height: u32,
    minecraft_dir: Option<PathBuf>,
    reports: Option<PathBuf>,
    version_id: String,
}

impl Default for Args {
    fn default() -> Self {
        Args {
            server: "127.0.0.1:25565".to_string(),
            username: "Horizon".to_string(),
            view_distance: 8,
            fov: 70.0,
            backend: None,
            adapter: None,
            present: None,
            bench_flight: false,
            width: 1280,
            height: 720,
            minecraft_dir: None,
            reports: None,
            version_id: "26.3".to_string(),
        }
    }
}

impl Args {
    fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Args, String> {
        let mut parsed = Args::default();
        let mut iter = args.into_iter();
        while let Some(flag) = iter.next() {
            let mut value = || iter.next().ok_or_else(|| format!("{flag} needs a value"));
            match flag.as_str() {
                "--server" => parsed.server = value()?,
                "--username" => parsed.username = value()?,
                "--view-distance" => {
                    let raw = value()?;
                    let distance: i8 = raw
                        .parse()
                        .map_err(|_| format!("--view-distance must be a number, got {raw:?}"))?;
                    if !(2..=32).contains(&distance) {
                        return Err("--view-distance must be between 2 and 32".to_string());
                    }
                    parsed.view_distance = distance;
                }
                "--fov" => {
                    let raw = value()?;
                    let fov: f32 = raw
                        .parse()
                        .map_err(|_| format!("--fov must be a number, got {raw:?}"))?;
                    if !(30.0..=110.0).contains(&fov) {
                        return Err("--fov must be between 30 and 110".to_string());
                    }
                    parsed.fov = fov;
                }
                "--minecraft-dir" => parsed.minecraft_dir = Some(PathBuf::from(value()?)),
                "--reports" => parsed.reports = Some(PathBuf::from(value()?)),
                "--version-id" => parsed.version_id = value()?,
                "--backend" => parsed.backend = Some(value()?),
                "--adapter" => parsed.adapter = Some(value()?),
                "--present" => {
                    let raw = value()?.to_ascii_lowercase();
                    if !matches!(raw.as_str(), "fifo" | "mailbox" | "immediate") {
                        return Err("--present must be fifo, mailbox, or immediate".to_string());
                    }
                    parsed.present = Some(raw);
                }
                "--bench-flight" => parsed.bench_flight = true,
                "--width" => {
                    parsed.width = value()?.parse().map_err(|_| "--width must be a number")?
                }
                "--height" => {
                    parsed.height = value()?.parse().map_err(|_| "--height must be a number")?
                }
                "--help" | "-h" => {
                    print!("{USAGE}");
                    std::process::exit(0);
                }
                other => return Err(format!("unknown option {other:?} (try --help)")),
            }
        }
        if parsed.username.is_empty() || parsed.username.len() > 16 {
            return Err("--username must be 1-16 characters".to_string());
        }
        Ok(parsed)
    }
}

fn run() -> Result<(), String> {
    let args = Args::parse(std::env::args().skip(1))?;
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let minecraft_dir = resolve_minecraft_dir(args.minecraft_dir.as_deref());
    let version = discover_strict(&minecraft_dir, &args.version_id).map_err(|e| e.to_string())?;
    if version.protocol != mc_client_net::session::PROTOCOL_VERSION {
        tracing::warn!(
            found = version.protocol,
            expected = mc_client_net::session::PROTOCOL_VERSION,
            "installed game protocol differs from the client's; the session may fail"
        );
    }
    tracing::info!(version = %version.name, protocol = version.protocol, "vanilla version found");

    let reports = args
        .reports
        .clone()
        .unwrap_or_else(|| PathBuf::from("cache/data-generator/reports"));
    let registry = DataRegistry::load(&reports).map_err(|e| {
        format!(
            "cannot load the block registry from {}: {e}\n\
             Run the data generator against your vanilla install and place the reports there, or pass --reports.",
            reports.display()
        )
    })?;
    tracing::info!(states = registry.state_count(), "block registry loaded");

    let jar = minecraft_dir
        .join("versions")
        .join(&args.version_id)
        .join(format!("{}.jar", args.version_id));
    if !jar.is_file() {
        return Err(format!(
            "cannot find the client jar at {} (pass --minecraft-dir or --version-id)",
            jar.display()
        ));
    }
    let mut block_names: Vec<String> = registry.blocks.keys().cloned().collect();
    block_names.sort();
    let atlas_start = Instant::now();
    let atlas = Atlas::load_from_jar(&jar, &block_names)?;
    tracing::info!(
        elapsed_ms = atlas_start.elapsed().as_secs_f64() * 1000.0,
        tiles = atlas.len(),
        width = atlas.width,
        height = atlas.height,
        "texture atlas built (load + mip generation)"
    );
    let table = BlockTable::from_registry(&registry);
    let total_states = registry.state_count();

    let event_loop = EventLoop::new().map_err(|e| format!("cannot start the window loop: {e}"))?;
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = App::new(args, Arc::new(atlas), Arc::new(table), total_states);
    event_loop
        .run_app(&mut app)
        .map_err(|e| format!("window loop failed: {e}"))?;
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("[horizon-client] error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Keeps `IVec3` referenced from tests and future code paths.
#[allow(dead_code)]
fn block_center(block: IVec3) -> glam::Vec3 {
    block.as_vec3()
}
