struct Camera {
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    fog_color: vec4<f32>,
    fog: vec4<f32>,
};

@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var atlas_tex: texture_2d<f32>;
@group(0) @binding(2) var atlas_sampler: sampler;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) light: f32,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) light: f32,
    @location(2) world: vec3<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip = camera.view_proj * vec4<f32>(in.position, 1.0);
    out.uv = in.uv;
    out.light = in.light;
    out.world = in.position;
    return out;
}

fn lit_color(in: VsOut) -> vec4<f32> {
    let texel = textureSample(atlas_tex, atlas_sampler, in.uv);
    let lit = texel.rgb * in.light;
    let dist = distance(camera.eye.xyz, in.world);
    let span = max(camera.fog.y - camera.fog.x, 0.001);
    let fog_factor = clamp((dist - camera.fog.x) / span, 0.0, 1.0);
    let color = mix(lit, camera.fog_color.rgb, fog_factor);
    return vec4<f32>(color, texel.a);
}

// Opaque pass: fully transparent texels are cut away, everything else is
// written as-is.
@fragment
fn fs_opaque(in: VsOut) -> @location(0) vec4<f32> {
    let color = lit_color(in);
    if (color.a < 0.5) {
        discard;
    }
    return vec4<f32>(color.rgb, 1.0);
}

// Transparent pass: keeps the texture alpha for blending.
@fragment
fn fs_blend(in: VsOut) -> @location(0) vec4<f32> {
    let color = lit_color(in);
    if (color.a < 0.01) {
        discard;
    }
    return color;
}