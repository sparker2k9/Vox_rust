//! The wgpu scene renderer: chunk pipeline (opaque + transparent), depth
//! buffer, atlas upload, selection outline, and the 2D debug overlay.
//!
//! GPU-independent pieces (uniform layout, projection helper) are plain
//! structs so the math can be tested without an adapter. The renderer also
//! supports a headless mode that renders into an offscreen texture and
//! reads it back, which is what the golden render test uses.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use glam::{IVec3, Mat4, Vec3, Vec4};

use crate::atlas::Atlas;
use crate::camera::Camera;
use crate::mesher::{MeshData, Vertex};

/// Depth format used by the scene target.
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Colour format used for offscreen/headless rendering.
pub const HEADLESS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Camera uniform bytes: mat4 view-projection, eye xyz, fog colour rgb,
/// fog near/far. 112 bytes (four 16-byte rows plus three padded vec4s).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct CameraUniform {
    pub view_proj: [[f32; 4]; 4],
    pub eye: [f32; 4],
    pub fog_color: [f32; 4],
    pub fog: [f32; 4],
}

impl CameraUniform {
    /// Builds the uniform for a camera looking at a chunk scene.
    pub fn from_camera(camera: &Camera, fog_near: f32, fog_far: f32) -> CameraUniform {
        CameraUniform {
            view_proj: camera.view_projection().to_cols_array_2d(),
            eye: camera.eye().extend(1.0).to_array(),
            fog_color: sky_color().extend(1.0).to_array(),
            fog: [fog_near, fog_far, 0.0, 0.0],
        }
    }
}

/// The flat sky colour the clear pass uses and fog fades to.
pub fn sky_color() -> Vec3 {
    Vec3::new(0.53, 0.68, 0.92)
}

/// One vertex of the 2D overlay.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
struct OverlayVertex {
    position: [f32; 2],
    uv: [f32; 2],
    mode: f32,
}

impl OverlayVertex {
    const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<OverlayVertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32],
    };
}

/// Overlay uniform: screen size, then the background colour.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
struct OverlayUniform {
    size: [f32; 4],
    color: [f32; 4],
}

/// Counters the debug overlay prints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderStats {
    pub draw_calls: u32,
    pub chunk_draws: u32,
    pub triangles: u32,
}

struct ChunkBuffers {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    transparent_vertices: wgpu::Buffer,
    transparent_indices: wgpu::Buffer,
    transparent_index_count: u32,
    /// World-space AABB `[minx, miny, minz, maxx, maxy, maxz]` for frustum culling.
    aabb: [f32; 6],
}

/// A view frustum extracted from a view-projection matrix, used to cull
/// whole chunks before issuing draw calls.
struct Frustum {
    /// Six planes `[a, b, c, d]`, each with `a*x + b*y + c*z + d >= 0` inside.
    planes: [[f32; 4]; 6],
}

impl Frustum {
    fn from_view_projection(m: glam::Mat4) -> Frustum {
        let r0 = m.row(0);
        let r1 = m.row(1);
        let r2 = m.row(2);
        let r3 = m.row(3);
        let add = |a: glam::Vec4, b: glam::Vec4| a + b;
        let sub = |a: glam::Vec4, b: glam::Vec4| a - b;
        // WebGPU clip space is z in 0..1, so near = row2, far = row3 - row2.
        let raw = [
            add(r3, r0),
            sub(r3, r0),
            add(r3, r1),
            sub(r3, r1),
            r2,
            sub(r3, r2),
        ];
        let mut planes = [[0.0f32; 4]; 6];
        for (slot, plane) in planes.iter_mut().zip(raw) {
            let normal = glam::Vec3::new(plane.x, plane.y, plane.z);
            let len = normal.length().max(1e-6);
            *slot = [plane.x / len, plane.y / len, plane.z / len, plane.w / len];
        }
        Frustum { planes }
    }

    /// Whether the AABB intersects the frustum (conservative; never culls a
    /// box that is actually visible).
    fn intersects(&self, aabb: &[f32; 6]) -> bool {
        let (minx, miny, minz, maxx, maxy, maxz) =
            (aabb[0], aabb[1], aabb[2], aabb[3], aabb[4], aabb[5]);
        for p in &self.planes {
            // The AABB corner furthest along the plane normal.
            let px = if p[0] >= 0.0 { maxx } else { minx };
            let py = if p[1] >= 0.0 { maxy } else { miny };
            let pz = if p[2] >= 0.0 { maxz } else { minz };
            if p[0] * px + p[1] * py + p[2] * pz + p[3] < 0.0 {
                return false;
            }
        }
        true
    }
}

/// A camera uniform buffer plus the bind group that binds it alone.
struct CameraBinding {
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

/// GPU resources shared by the scene and overlay.
pub struct Renderer {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    surface: Option<wgpu::Surface<'static>>,
    depth_view: wgpu::TextureView,
    camera: CameraBinding,
    scene_bind_group: Option<wgpu::BindGroup>,
    opaque_pipeline: wgpu::RenderPipeline,
    blend_pipeline: wgpu::RenderPipeline,
    scene_layout: wgpu::BindGroupLayout,
    atlas_view: wgpu::TextureView,
    atlas_sampler: wgpu::Sampler,
    outline_pipeline: wgpu::RenderPipeline,
    outline_buffer: wgpu::Buffer,
    overlay_pipeline: wgpu::RenderPipeline,
    overlay_uniform: wgpu::Buffer,
    overlay_texture: wgpu::Texture,
    overlay_texture_view: wgpu::TextureView,
    overlay_bind_group_layout: wgpu::BindGroupLayout,
    overlay_bind_group: Option<wgpu::BindGroup>,
    overlay_ready: bool,
    overlay_sampler: wgpu::Sampler,
    overlay_vertices: wgpu::Buffer,
    chunks: HashMap<(i32, i32), ChunkBuffers>,
    width: u32,
    height: u32,
    pub stats: RenderStats,
    /// View-projection of the last `set_camera`, for frustum culling.
    view_projection: glam::Mat4,
    /// Reusable offscreen target for headless rendering (avoids allocating a
    /// full-resolution texture every frame).
    headless_target: Option<(wgpu::Texture, wgpu::TextureView)>,
    /// Whether per-chunk frustum culling is applied (toggle for benchmarks).
    culling: bool,
}

/// Options for building a renderer.
pub struct RendererOptions {
    /// Surface to present to; `None` for headless rendering and tests.
    pub surface: Option<wgpu::Surface<'static>>,
    pub width: u32,
    pub height: u32,
    pub format: wgpu::TextureFormat,
    pub present_mode: wgpu::PresentMode,
}

impl Renderer {
    /// Creates the renderer. If a surface is given, it is configured here.
    pub fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        atlas: &Atlas,
        options: RendererOptions,
    ) -> Renderer {
        let width = options.width.max(1);
        let height = options.height.max(1);
        let format = options.format;

        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("camera bind group layout"),
            entries: &[uniform_entry(0)],
        });
        let camera_buffer = create_uniform_buffer(
            &device,
            "camera uniform",
            std::mem::size_of::<CameraUniform>() as u64,
        );
        let camera_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("camera bind group"),
            layout: &camera_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: camera_buffer.as_entire_binding(),
            }],
        });
        let scene_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene bind group layout"),
            entries: &[uniform_entry(0), texture_entry(1), sampler_entry(2)],
        });
        let atlas_texture = upload_atlas(&device, &queue, atlas);
        let atlas_view = atlas_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let atlas_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("atlas sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            lod_min_clamp: 0.0,
            lod_max_clamp: (atlas.levels.len().saturating_sub(1)) as f32,
            ..Default::default()
        });
        let scene_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("scene pipeline layout"),
                bind_group_layouts: &[Some(&scene_layout)],
                immediate_size: 0,
            });
        let chunk_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("chunk shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/chunk.wgsl").into()),
        });
        let opaque_pipeline = build_chunk_pipeline(
            &device,
            &scene_pipeline_layout,
            &chunk_shader,
            ChunkPipelineOptions {
                label: "opaque chunk pipeline",
                format,
                fragment_entry: "fs_opaque",
                blend: None,
                depth_write: true,
            },
        );
        let blend_pipeline = build_chunk_pipeline(
            &device,
            &scene_pipeline_layout,
            &chunk_shader,
            ChunkPipelineOptions {
                label: "transparent chunk pipeline",
                format,
                fragment_entry: "fs_blend",
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                depth_write: false,
            },
        );

        let outline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("outline pipeline layout"),
            bind_group_layouts: &[Some(&camera_layout)],
            immediate_size: 0,
        });
        let outline_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("outline shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/outline.wgsl").into()),
        });
        let outline_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("outline pipeline"),
            layout: Some(&outline_layout),
            vertex: wgpu::VertexState {
                module: &outline_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 12,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3],
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &outline_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let outline_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("outline vertices"),
            size: 24 * 12,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let overlay_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("overlay bind group layout"),
                entries: &[uniform_entry(0), texture_entry(1), sampler_entry(2)],
            });
        let overlay_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("overlay shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/overlay.wgsl").into()),
        });
        let overlay_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("overlay pipeline layout"),
                bind_group_layouts: &[Some(&overlay_bind_group_layout)],
                immediate_size: 0,
            });
        let overlay_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("overlay pipeline"),
            layout: Some(&overlay_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &overlay_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(OverlayVertex::LAYOUT)],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &overlay_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let overlay_uniform = create_uniform_buffer(&device, "overlay uniform", 32);
        let overlay_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("overlay sampler"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let (overlay_texture, overlay_texture_view) =
            create_overlay_texture(&device, width, height);
        let overlay_vertices = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("overlay vertices"),
            size: (12 * std::mem::size_of::<OverlayVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let depth_view = create_depth_view(&device, width, height);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width,
            height,
            present_mode: options.present_mode,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: Vec::new(),
        };
        if let Some(surface) = &options.surface {
            surface.configure(&device, &config);
        }

        // 3 shader modules (chunk, outline, overlay) → 4 render pipelines
        // (opaque chunk, transparent chunk, outline, overlay). Each
        // create_render_pipeline is a synchronous shader compile.
        tracing::info!(
            shader_modules = 3,
            render_pipelines = 4,
            "renderer pipelines created"
        );

        Renderer {
            device,
            queue,
            config,
            surface: options.surface,
            depth_view,
            camera: CameraBinding {
                buffer: camera_buffer,
                bind_group: camera_bind_group,
            },
            scene_bind_group: None,
            opaque_pipeline,
            blend_pipeline,
            scene_layout,
            atlas_view,
            atlas_sampler,
            outline_pipeline,
            outline_buffer,
            overlay_pipeline,
            overlay_uniform,
            overlay_texture,
            overlay_texture_view,
            overlay_bind_group_layout,
            overlay_bind_group: None,
            overlay_ready: false,
            overlay_sampler,
            overlay_vertices,
            chunks: HashMap::new(),
            width,
            height,
            stats: RenderStats::default(),
            view_projection: glam::Mat4::IDENTITY,
            headless_target: None,
            culling: true,
        }
    }

    /// Enables or disables per-chunk frustum culling (for benchmarks).
    pub fn set_culling(&mut self, enabled: bool) {
        self.culling = enabled;
    }

    /// Re-creates the surface configuration and depth/overlay targets.
    pub fn resize(&mut self, width: u32, height: u32) {
        let width = width.max(1);
        let height = height.max(1);
        if (width, height) == (self.width, self.height) {
            return;
        }
        self.width = width;
        self.height = height;
        self.config.width = width;
        self.config.height = height;
        if let Some(surface) = &self.surface {
            surface.configure(&self.device, &self.config);
        }
        self.depth_view = create_depth_view(&self.device, width, height);
        // The offscreen target is size-dependent; drop it so it is recreated.
        self.headless_target = None;
        let (texture, view) = create_overlay_texture(&self.device, width, height);
        self.overlay_texture = texture;
        self.overlay_texture_view = view;
        // The overlay texture changed, so the cached bind group is stale.
        self.overlay_bind_group = None;
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Replaces the surface, e.g. after a lost swap chain.
    pub fn set_surface(&mut self, surface: wgpu::Surface<'static>) {
        surface.configure(&self.device, &self.config);
        self.surface = Some(surface);
    }

    /// Uploads (or replaces) one chunk mesh. Empty meshes remove the entry.
    pub fn upload_mesh(&mut self, key: (i32, i32), mesh: &MeshData) {
        if mesh.is_empty() {
            self.chunks.remove(&key);
            return;
        }
        let buffers = ChunkBuffers {
            vertices: upload_vertices(&self.device, &self.queue, "chunk vertices", &mesh.opaque),
            indices: upload_indices(
                &self.device,
                &self.queue,
                "chunk indices",
                &mesh.opaque_indices,
            ),
            index_count: mesh.opaque_indices.len() as u32,
            transparent_vertices: upload_vertices(
                &self.device,
                &self.queue,
                "chunk transparent vertices",
                &mesh.transparent,
            ),
            transparent_indices: upload_indices(
                &self.device,
                &self.queue,
                "chunk transparent indices",
                &mesh.transparent_indices,
            ),
            transparent_index_count: mesh.transparent_indices.len() as u32,
            aabb: world_aabb(key, mesh),
        };
        self.chunks.insert(key, buffers);
    }

    /// Drops a chunk's GPU buffers.
    pub fn remove_mesh(&mut self, key: (i32, i32)) {
        self.chunks.remove(&key);
    }

    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// The scene bind group, created on first use.
    ///
    /// Note: a wgpu bind group stores a *handle* to the uniform buffer, not a
    /// snapshot of its bytes, and queue writes are ordered, so creating this
    /// before or after `set_camera` cannot change what the shader reads. The
    /// lazy creation here is therefore not a correctness fix (see
    /// `docs/c1-limitations.md`); it is kept only so the group is built after
    /// the first frame's camera write, which is the natural order. Use
    /// [`Self::prime_scene_bind_group`] to force the eager (original) order.
    fn scene_bind_group(&mut self) -> &wgpu::BindGroup {
        if self.scene_bind_group.is_none() {
            self.scene_bind_group = Some(self.make_scene_bind_group());
        }
        self.scene_bind_group.as_ref().expect("scene bind group")
    }

    /// Builds a fresh scene bind group from the current camera buffer, atlas
    /// view and sampler.
    fn make_scene_bind_group(&self) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene bind group"),
            layout: &self.scene_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.camera.buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&self.atlas_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.atlas_sampler),
                },
            ],
        })
    }

    /// Creates the scene bind group eagerly, before the camera uniform is
    /// written. This reproduces the *original* ordering (bind group built in
    /// `new`, before `set_camera`) and exists so a test can prove that the
    /// ordering is not what produced a zero `view_proj`.
    pub fn prime_scene_bind_group(&mut self) {
        if self.scene_bind_group.is_none() {
            self.scene_bind_group = Some(self.make_scene_bind_group());
        }
    }

    /// The overlay bind group, created on first use (see `scene_bind_group`).
    fn overlay_bind_group(&mut self) -> &wgpu::BindGroup {
        if self.overlay_bind_group.is_none() {
            self.overlay_bind_group =
                Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("overlay bind group"),
                    layout: &self.overlay_bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.overlay_uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &self.overlay_texture_view,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&self.overlay_sampler),
                        },
                    ],
                }));
        }
        self.overlay_bind_group
            .as_ref()
            .expect("overlay bind group")
    }

    /// Writes the camera uniform for this frame.
    pub fn set_camera(&mut self, camera: &Camera) {
        let uniform = CameraUniform::from_camera(camera, 96.0, 160.0);
        self.queue
            .write_buffer(&self.camera.buffer, 0, bytemuck::bytes_of(&uniform));
        self.view_projection = camera.view_projection();
    }

    /// Writes the 24 outline line vertices for the block under the cursor.
    pub fn set_outline(&mut self, block: Option<IVec3>) {
        let mut data = [[0.0f32; 3]; 24];
        if let Some(block) = block {
            let base = block.as_vec3() - Vec3::splat(0.002);
            let far = block.as_vec3() + Vec3::splat(1.002);
            let edges = [
                ([0, 0, 0], [1, 0, 0]),
                ([1, 0, 0], [1, 0, 1]),
                ([1, 0, 1], [0, 0, 1]),
                ([0, 0, 1], [0, 0, 0]),
                ([0, 1, 0], [1, 1, 0]),
                ([1, 1, 0], [1, 1, 1]),
                ([1, 1, 1], [0, 1, 1]),
                ([0, 1, 1], [0, 1, 0]),
                ([0, 0, 0], [0, 1, 0]),
                ([1, 0, 0], [1, 1, 0]),
                ([1, 0, 1], [1, 1, 1]),
                ([0, 0, 1], [0, 1, 1]),
            ];
            let corner = |c: [i32; 3]| -> [f32; 3] {
                let mut out = [0.0f32; 3];
                for axis in 0..3 {
                    out[axis] = if c[axis] == 0 { base[axis] } else { far[axis] };
                }
                out
            };
            for (index, (from, to)) in edges.iter().enumerate() {
                data[index * 2] = corner(*from);
                data[index * 2 + 1] = corner(*to);
            }
        }
        self.queue
            .write_buffer(&self.outline_buffer, 0, bytemuck::cast_slice(&data));
    }

    /// Uploads the debug overlay bitmap and prepares its geometry. Must be
    /// called before [`Self::render`] with a non-zero overlay line count.
    pub fn prepare_overlay(&mut self, lines: &[String]) {
        let (text_width, text_height, pixels) = crate::font::render_block(lines);
        let (width, height) = self.size();
        let mut rgba = vec![0u8; (width * height * 4) as usize];
        for (index, &coverage) in pixels.iter().enumerate() {
            let x = (index as u32) % text_width.max(1);
            let y = (index as u32) / text_width.max(1);
            if x >= width || y >= height {
                continue;
            }
            let offset = ((y * width + x) * 4) as usize;
            rgba[offset] = coverage;
            rgba[offset + 3] = coverage;
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.overlay_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        // Background panel + text quad.
        let margin = 4.0f32;
        let panel_x0 = margin;
        let panel_y0 = margin;
        let panel_x1 = (margin + text_width as f32 + margin).min(width as f32);
        let panel_y1 = (margin + text_height as f32 + margin).min(height as f32);
        let u1 = text_width as f32 / width as f32;
        let v1 = text_height as f32 / height as f32;
        let verts = [
            quad(panel_x0, panel_y0, panel_x1, panel_y1, 0.0, 0.0, 0.0),
            quad(
                panel_x0 + margin,
                panel_y0 + margin,
                panel_x0 + margin + text_width as f32,
                panel_y0 + margin + text_height as f32,
                u1,
                v1,
                1.0,
            ),
        ];
        let mut flat = Vec::with_capacity(12);
        for quad in verts {
            flat.extend_from_slice(&quad);
        }
        self.queue
            .write_buffer(&self.overlay_vertices, 0, bytemuck::cast_slice(&flat));
        let uniform = OverlayUniform {
            size: [width as f32, height as f32, 0.0, 0.0],
            color: [0.05, 0.07, 0.09, 0.65],
        };
        self.queue
            .write_buffer(&self.overlay_uniform, 0, bytemuck::bytes_of(&uniform));
        self.overlay_ready = true;
    }

    /// Renders one frame and presents it when there is a surface.
    pub fn render(&mut self) {
        let (width, height) = self.size();

        let (view, surface_texture) = match &self.surface {
            Some(surface) => match surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(texture)
                | wgpu::CurrentSurfaceTexture::Suboptimal(texture) => {
                    let view = texture
                        .texture
                        .create_view(&wgpu::TextureViewDescriptor::default());
                    (view, Some(texture))
                }
                wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                    tracing::info!("surface out of date; reconfiguring");
                    surface.configure(&self.device, &self.config);
                    return;
                }
                other => {
                    tracing::warn!(status = ?other, "skipping frame: surface unavailable");
                    return;
                }
            },
            None => {
                if self.headless_target.is_none() {
                    let texture = create_headless_target(&self.device, width, height);
                    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                    self.headless_target = Some((texture, view));
                }
                let view = self.headless_target.as_ref().expect("target").1.clone();
                (view, None)
            }
        };

        self.render_to_view(&view, false);
        if let Some(texture) = surface_texture {
            self.queue.present(texture);
        }
    }

    /// Renders one frame into the offscreen target and reads it back as
    /// tightly-packed RGBA8 rows.
    pub fn render_headless(&mut self) -> Vec<u8> {
        let (width, height) = self.size();
        let texture = create_headless_target(&self.device, width, height);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        self.render_to_view(&view, false);
        read_texture(&self.device, &self.queue, &texture, width, height)
    }

    fn render_to_view(&mut self, view: &wgpu::TextureView, clear: bool) {
        let (width, height) = self.size();
        let mut stats = RenderStats::default();
        let frustum = Frustum::from_view_projection(self.view_projection);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame encoder"),
            });
        let load = if clear {
            wgpu::LoadOp::Clear(wgpu::Color::BLACK)
        } else {
            wgpu::LoadOp::Clear(wgpu::Color {
                r: sky_color().x as f64,
                g: sky_color().y as f64,
                b: sky_color().z as f64,
                a: 1.0,
            })
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.opaque_pipeline);
            let bg = self.scene_bind_group();
            pass.set_bind_group(0, Some(bg), &[]);
            for buffers in self.chunks.values() {
                if self.culling && !frustum.intersects(&buffers.aabb) {
                    continue;
                }
                pass.set_vertex_buffer(0, buffers.vertices.slice(..));
                pass.set_index_buffer(buffers.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..buffers.index_count, 0, 0..1);
                stats.draw_calls += 1;
                stats.chunk_draws += 1;
                stats.triangles += buffers.index_count / 3;
            }

            pass.set_pipeline(&self.outline_pipeline);
            pass.set_bind_group(0, Some(&self.camera.bind_group), &[]);
            pass.set_vertex_buffer(0, self.outline_buffer.slice(..));
            pass.draw(0..24, 0..1);
            stats.draw_calls += 1;

            pass.set_pipeline(&self.blend_pipeline);
            let bg = self.scene_bind_group();
            pass.set_bind_group(0, Some(bg), &[]);
            for buffers in self.chunks.values() {
                if buffers.transparent_index_count == 0 {
                    continue;
                }
                if self.culling && !frustum.intersects(&buffers.aabb) {
                    continue;
                }
                pass.set_vertex_buffer(0, buffers.transparent_vertices.slice(..));
                pass.set_index_buffer(
                    buffers.transparent_indices.slice(..),
                    wgpu::IndexFormat::Uint32,
                );
                pass.draw_indexed(0..buffers.transparent_index_count, 0, 0..1);
                stats.draw_calls += 1;
                stats.chunk_draws += 1;
                stats.triangles += buffers.transparent_index_count / 3;
            }
        }
        if self.overlay_ready {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("overlay pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.overlay_pipeline);
            let bg = self.overlay_bind_group();
            pass.set_bind_group(0, Some(bg), &[]);
            pass.set_vertex_buffer(0, self.overlay_vertices.slice(..));
            pass.draw(0..12, 0..1);
            stats.draw_calls += 1;
        }
        let _ = (width, height);
        self.stats = stats;
        self.queue.submit([encoder.finish()]);
    }
}

/// The adapter name headless rendering would use, or `None` when no GPU
/// backend is available. Tests use this to skip on machines without one.
pub fn headless_adapter_name() -> Option<String> {
    let instance = wgpu::Instance::default();
    crate::adapter::enumerate(&instance, wgpu::Backends::all(), None)
        .into_iter()
        .next()
        .map(|candidate| candidate.report.name)
}

/// Renders a scene headlessly and returns the RGBA8 pixels.
///
/// Returns `Err` with a human-readable message when no adapter exists, so
/// tests can skip rather than fail on machines without a GPU backend.
pub fn headless_render(
    atlas: &Atlas,
    meshes: &[((i32, i32), MeshData)],
    camera: &Camera,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, String> {
    let instance = wgpu::Instance::default();
    let (adapter, _report) = crate::adapter::select(
        &instance,
        wgpu::Backends::all(),
        None,
        crate::adapter::Selection::PreferHardware,
    )?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("headless device"),
        required_features: wgpu::Features::empty(),
        required_limits: crate::adapter::request_limits(),
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        memory_hints: wgpu::MemoryHints::default(),
        trace: wgpu::Trace::Off,
    }))
    .map_err(|e| format!("no GPU device available: {e}"))?;

    let mut renderer = Renderer::new(
        device,
        queue,
        atlas,
        RendererOptions {
            surface: None,
            width,
            height,
            format: HEADLESS_FORMAT,
            present_mode: wgpu::PresentMode::Fifo,
        },
    );
    renderer.set_camera(camera);
    for (key, mesh) in meshes {
        renderer.upload_mesh(*key, mesh);
    }
    Ok(renderer.render_headless())
}

/// World-space AABB for a chunk: the mesh is chunk-local, so offset by the
/// chunk key (16 blocks per chunk) before culling.
fn world_aabb(key: (i32, i32), mesh: &MeshData) -> [f32; 6] {
    let mut aabb = mesh_aabb(mesh);
    let ox = key.0 as f32 * 16.0;
    let oz = key.1 as f32 * 16.0;
    aabb[0] += ox;
    aabb[3] += ox;
    aabb[2] += oz;
    aabb[5] += oz;
    aabb
}

fn mesh_aabb(mesh: &MeshData) -> [f32; 6] {
    let mut min = [f32::MAX; 3];
    let mut max = [f32::MIN; 3];
    let mut any = false;
    for vertex in mesh.opaque.iter().chain(mesh.transparent.iter()) {
        for axis in 0..3 {
            min[axis] = min[axis].min(vertex.position[axis]);
            max[axis] = max[axis].max(vertex.position[axis]);
        }
        any = true;
    }
    if any {
        [min[0], min[1], min[2], max[0], max[1], max[2]]
    } else {
        [0.0; 6]
    }
}

fn quad(x0: f32, y0: f32, x1: f32, y1: f32, u1: f32, v1: f32, mode: f32) -> [OverlayVertex; 6] {
    let v = |x: f32, y: f32, u: f32, v: f32| OverlayVertex {
        position: [x, y],
        uv: [u, v],
        mode,
    };
    [
        v(x0, y0, 0.0, 0.0),
        v(x1, y0, u1, 0.0),
        v(x1, y1, u1, v1),
        v(x0, y0, 0.0, 0.0),
        v(x1, y1, u1, v1),
        v(x0, y1, 0.0, v1),
    ]
}

fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

fn create_uniform_buffer(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

struct ChunkPipelineOptions<'a> {
    label: &'a str,
    format: wgpu::TextureFormat,
    fragment_entry: &'a str,
    blend: Option<wgpu::BlendState>,
    depth_write: bool,
}

fn build_chunk_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    options: ChunkPipelineOptions<'_>,
) -> wgpu::RenderPipeline {
    let ChunkPipelineOptions {
        label,
        format,
        fragment_entry,
        blend,
        depth_write,
    } = options;
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(Vertex::LAYOUT)],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            // Outward faces are counter-clockwise in world space; keep them
            // as front and cull the back faces. (Verified by the headless
            // golden test: the floor must remain visible.)
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: Some(wgpu::Face::Back),
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(depth_write),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment_entry),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn upload_vertices(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    vertices: &[Vertex],
) -> wgpu::Buffer {
    let size = (vertices.len().max(1) * std::mem::size_of::<Vertex>()) as u64;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !vertices.is_empty() {
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(vertices));
    }
    buffer
}

fn upload_indices(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    indices: &[u32],
) -> wgpu::Buffer {
    let size = (indices.len().max(1) * 4) as u64;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !indices.is_empty() {
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(indices));
    }
    buffer
}

fn upload_atlas(device: &wgpu::Device, queue: &wgpu::Queue, atlas: &Atlas) -> wgpu::Texture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("atlas"),
        size: wgpu::Extent3d {
            width: atlas.width,
            height: atlas.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: atlas.levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, data) in atlas.levels.iter().enumerate() {
        let width = (atlas.width >> level).max(1);
        let height = (atlas.height >> level).max(1);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }
    texture
}

fn create_depth_view(device: &wgpu::Device, width: u32, height: u32) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("depth"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

fn create_headless_target(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("headless target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HEADLESS_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn create_overlay_texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("overlay texture"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

/// Copies a rendered texture into host memory.
fn read_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<u8> {
    // bytes_per_row must be a multiple of 256 for buffer copies.
    let unpadded = width * 4;
    let padded = unpadded.div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: (padded * height) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("readback encoder"),
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);

    let slice = buffer.slice(..);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let mapped = slice.get_mapped_range().expect("buffer mapped");
    let mut out = vec![0u8; (unpadded * height) as usize];
    for y in 0..height {
        let src = (y * padded) as usize;
        let dst = (y * unpadded) as usize;
        out[dst..dst + unpadded as usize].copy_from_slice(&mapped[src..src + unpadded as usize]);
    }
    drop(mapped);
    buffer.unmap();
    let _ = receiver.recv();
    out
}

/// CPU-side reference transform used by the golden test: projects a world
/// point through the camera uniform exactly as the vertex shader does.
pub fn project(uniform: &CameraUniform, point: Vec3) -> Vec4 {
    let matrix = Mat4::from_cols_array_2d(&uniform.view_proj);
    matrix * point.extend(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_uniform_has_the_expected_layout() {
        assert_eq!(std::mem::size_of::<CameraUniform>(), 112);
        let camera = Camera::new(Vec3::new(8.0, 70.0, 8.0), 16.0 / 9.0);
        let uniform = CameraUniform::from_camera(&camera, 96.0, 160.0);
        assert_eq!(uniform.eye[0], 8.0);
        assert_eq!(uniform.eye[2], 8.0);
        assert_eq!(uniform.fog[0], 96.0);
        assert_eq!(uniform.fog[1], 160.0);
    }

    #[test]
    fn project_keeps_the_view_axis_centred() {
        let camera = Camera::new(Vec3::new(8.0, 70.0, 8.0), 16.0 / 9.0);
        let uniform = CameraUniform::from_camera(&camera, 96.0, 160.0);
        let ahead = project(&uniform, camera.position + camera.forward() * 10.0);
        assert!(ahead.x.abs() < 1e-4);
        assert!(ahead.y.abs() < 1e-4);
        assert!(ahead.w > 0.0);
    }

    #[test]
    fn eye_uniform_matches_the_camera() {
        let camera = Camera::new(Vec3::new(-3.0, 12.5, 4.25), 1.0);
        let uniform = CameraUniform::from_camera(&camera, 1.0, 2.0);
        let eye = Vec3::new(uniform.eye[0], uniform.eye[1], uniform.eye[2]);
        assert!((eye - camera.position).length() < 1e-6);
    }

    #[test]
    fn camera_inside_a_chunk_keeps_it_looking_along_each_axis() {
        // Camera standing in chunk (0,0), above the surface, looking along
        // each of the four horizontal axes. Its own chunk must never cull.
        let own = [0.0, -64.0, 0.0, 16.0, -59.0, 16.0];
        for yaw in [0.0f32, 90.0, 180.0, 270.0] {
            let mut camera = Camera::new(Vec3::new(8.0, -56.0, 8.0), 16.0 / 9.0);
            camera.yaw = yaw.to_radians();
            let frustum = Frustum::from_view_projection(camera.view_projection());
            assert!(
                frustum.intersects(&own),
                "yaw {yaw} culled the camera's chunk"
            );
        }
    }

    #[test]
    fn box_straddling_the_near_plane_intersects() {
        let camera = Camera::new(Vec3::ZERO, 1.0);
        let frustum = Frustum::from_view_projection(camera.view_projection());
        // A box that crosses the near plane (near = 0.05).
        assert!(frustum.intersects(&[-1.0, -1.0, -0.06, 1.0, 1.0, -0.04]));
    }

    #[test]
    fn box_behind_the_camera_is_culled() {
        let camera = Camera::new(Vec3::ZERO, 1.0);
        let frustum = Frustum::from_view_projection(camera.view_projection());
        assert!(!frustum.intersects(&[-1.0, -1.0, 5.0, 1.0, 1.0, 6.0]));
    }

    #[test]
    fn box_at_the_far_plane_intersects() {
        let camera = Camera::new(Vec3::ZERO, 1.0);
        let frustum = Frustum::from_view_projection(camera.view_projection());
        // A box just inside the far plane (far = 512 in camera.rs).
        assert!(frustum.intersects(&[-1.0, -1.0, -511.0, 1.0, 1.0, -510.0]));
        // A box entirely beyond the far plane is culled.
        assert!(!frustum.intersects(&[-1.0, -1.0, -514.0, 1.0, 1.0, -513.0]));
    }

    #[test]
    fn frustum_keeps_boxes_in_front_and_culls_those_behind() {
        // Camera at the origin looking down -Z.
        let camera = Camera::new(Vec3::ZERO, 1.0);
        let frustum = Frustum::from_view_projection(camera.view_projection());
        // A box in front of the camera, near the view axis.
        assert!(frustum.intersects(&[-1.0, -1.0, -10.0, 1.0, 1.0, -9.0]));
        // A box behind the camera.
        assert!(!frustum.intersects(&[-1.0, -1.0, 5.0, 1.0, 1.0, 6.0]));
        // A box far off to the side, still in front but outside the frustum.
        assert!(!frustum.intersects(&[100.0, 100.0, -10.0, 101.0, 101.0, -9.0]));
    }
}
