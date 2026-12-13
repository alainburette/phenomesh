@group(0) @binding(0) var accum_tex: texture_2d<f32>;
@group(0) @binding(1) var reveal_tex: texture_2d<f32>;

const FULLSCREEN_TRIANGLE = array<vec2<f32>, 3>(
    vec2<f32>(-1.0, -1.0),
    vec2<f32>(3.0, -1.0),
    vec2<f32>(-1.0, 3.0),
);

@vertex
fn vs_fullscreen(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(FULLSCREEN_TRIANGLE[i], 0.0, 1.0);
}

const F16_MAX: f32 = 65504.0;

fn finite_accum(texel: vec2<i32>) -> vec4<f32> {
    return min(textureLoad(accum_tex, texel, 0), vec4<f32>(F16_MAX));
}

@fragment
fn fs_composite(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let texel = vec2<i32>(pos.xy);
    let reveal = textureLoad(reveal_tex, texel, 0).r;
    if reveal >= 1.0 {
        discard;
    }
    let accum = finite_accum(texel);
    return vec4<f32>(accum.rgb / max(accum.a, 1e-5), 1.0 - reveal);
}
