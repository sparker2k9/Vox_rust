struct Screen {
    size: vec4<f32>,
    color: vec4<f32>,
};

@group(0) @binding(0) var<uniform> screen: Screen;
@group(0) @binding(1) var text_tex: texture_2d<f32>;
@group(0) @binding(2) var text_sampler: sampler;

struct VsIn {
    @location(0) position: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) mode: f32,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) mode: f32,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    let ndc_x = in.position.x / screen.size.x * 2.0 - 1.0;
    let ndc_y = 1.0 - in.position.y / screen.size.y * 2.0;
    out.clip = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.uv = in.uv;
    out.mode = in.mode;
    return out;
}

// mode 0 = flat background quad, mode 1 = text glyph coverage.
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    if (in.mode < 0.5) {
        return screen.color;
    }
    let coverage = textureSample(text_tex, text_sampler, in.uv).r;
    return vec4<f32>(1.0, 1.0, 1.0, coverage * screen.color.a);
}
