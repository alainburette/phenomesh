struct Draw {
    view_proj: mat4x4<f32>,
    model: mat4x4<f32>,
    normal_matrix: mat4x4<f32>,
    color: vec3<f32>,
    opacity: f32,
    eye: vec3<f32>,
    style: u32,
    color_ko: vec3<f32>,
    lut_row: u32,
    color_shared: vec3<f32>,
    contour_spacing: f32,
    range: vec2<f32>,
    oit_depth_unit: f32,
    outline_half_px: f32,
    stripe_axis_over_width: vec3<f32>,
    pattern: u32,
    pattern_inv_size: f32,
    pattern_contrast: f32,
    pattern_fade_px: f32,
    _pad: f32,
};

@group(0) @binding(0) var<uniform> u: Draw;
@group(0) @binding(1) var lut: texture_2d<f32>;

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) scalar: f32,
    @location(3) owner_one_hot: vec3<f32>,
    @location(4) nan_corner: f32,
};

@vertex
fn vs_main(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) scalar: f32,
) -> VertexOut {
    let world = u.model * vec4<f32>(position, 1.0);
    var out: VertexOut;
    out.clip = u.view_proj * world;
    out.world = world.xyz;
    out.normal = (u.normal_matrix * vec4<f32>(normal, 0.0)).xyz;
    // NaN is caught here, on the value as stored: interpolating a NaN does not give NaN on every GPU
    // (Apple's turn it into a large number), so the fragment stage gets a finite scalar and a flag.
    let nan = is_nan(scalar);
    out.scalar = select(scalar, 0.0, nan);
    out.nan_corner = select(0.0, 1.0, nan);
    let id = clamp(i32(round(scalar)), OWNER_SHARED, OWNER_KO);
    out.owner_one_hot = vec3<f32>(f32(id == OWNER_SHARED), f32(id == OWNER_WT), f32(id == OWNER_KO));
    return out;
}

const AMBIENT: f32 = 0.25;
const STYLE_SCALAR: u32 = 1u;
const STYLE_OWNER: u32 = 2u;
const PATTERN_NONE: u32 = 0u;
const PATTERN_CHECKER: u32 = 1u;
const NO_VALUE_LINEAR_808080: vec3<f32> = vec3<f32>(0.21586, 0.21586, 0.21586);
const CONTOUR_DARKEN: f32 = 0.75;
const CONTOUR_WIDTH_PX: f32 = 1.5;
const OUTLINE_LINEAR_202020: vec3<f32> = vec3<f32>(0.014444, 0.014444, 0.014444);

// NaN by its bits: `x != x` can be optimized away.
fn is_nan(x: f32) -> bool {
    return (bitcast<u32>(x) & 0x7fffffffu) > 0x7f800000u;
}

// Derivatives are taken unconditionally so this stays in uniform control flow.
fn scalar_color(value: f32, nan_corner: f32) -> vec3<f32> {
    let nan = nan_corner > 0.0;
    let span = max(u.range.y - u.range.x, 1e-30);
    let t = clamp((value - u.range.x) / span, 0.0, 1.0);
    let index = i32(round(t * 255.0));
    let mapped = textureLoad(lut, vec2<i32>(index, i32(u.lut_row)), 0).rgb;

    let f = value / max(u.contour_spacing, 1e-30);
    let levels_per_px = fwidth(f);
    let from_line = abs(fract(f - 0.5) - 0.5);
    var line = 1.0 - smoothstep(0.0, max(CONTOUR_WIDTH_PX * levels_per_px, 1e-6), from_line);
    line = line * (1.0 - smoothstep(1.0 / 4.0, 1.0 / 2.0, levels_per_px));
    line = select(0.0, line, u.contour_spacing > 0.0);
    let contoured = mapped * (1.0 - CONTOUR_DARKEN * line);
    return select(contoured, NO_VALUE_LINEAR_808080, nan);
}

fn owner_color(owner: vec3<f32>) -> vec3<f32> {
    if owner.x >= owner.y && owner.x >= owner.z {
        return u.color_shared;
    }
    return select(u.color_ko, u.color, owner.y >= owner.z);
}

fn pixels_to_zero_crossing(linear: vec3<f32>) -> vec3<f32> {
    return abs(linear) / max(fwidth(linear), vec3<f32>(1e-6));
}

fn index_of_smallest(w: vec3<f32>) -> u32 {
    if w.z <= w.x && w.z <= w.y {
        return 2u;
    }
    if w.y <= w.x {
        return 1u;
    }
    return 0u;
}

// The three gradients are taken up front, in uniform control flow.
fn owner_boundary_px(w: vec3<f32>) -> f32 {
    let boundary_px_without = pixels_to_zero_crossing(vec3<f32>(w.y - w.z, w.x - w.z, w.x - w.y));
    return boundary_px_without[index_of_smallest(w)];
}

fn parity_sign(t: f32) -> f32 {
    return 1.0 - 2.0 * (floor(t) - 2.0 * floor(0.5 * t));
}

fn filtered_square(t: f32, t_per_px: f32) -> f32 {
    let px_to_edge = abs(fract(t + 0.5) - 0.5) / max(t_per_px, 1e-12);
    return parity_sign(t) * min(2.0 * px_to_edge, 1.0);
}

fn dark_cell_weight(world: vec3<f32>) -> f32 {
    let q = world * u.pattern_inv_size;
    let t = dot(world, u.stripe_axis_over_width);
    let wq = fwidth(q);
    let wt = fwidth(t);
    var s: f32;
    var w: f32;
    if u.pattern == PATTERN_CHECKER {
        s = filtered_square(q.x, wq.x) * filtered_square(q.y, wq.y)
            * filtered_square(q.z, wq.z);
        w = max(wq.x, max(wq.y, wq.z));
    } else {
        s = filtered_square(t, wt);
        w = wt;
    }
    let cell_px = 1.0 / max(w, 1e-12);
    let shown = smoothstep(0.5 * u.pattern_fade_px, u.pattern_fade_px, cell_px);
    return 0.5 - 0.5 * s * shown;
}

fn normalize_or(v: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let len2 = dot(v, v);
    return select(fallback, v * inverseSqrt(len2), len2 > 1e-30);
}

fn outline_coverage(px_from_boundary: f32) -> f32 {
    let cover = clamp(u.outline_half_px + 0.5 - px_from_boundary, 0.0, 1.0);
    return select(0.0, cover, u.outline_half_px > 0.0);
}

fn surface(in: VertexOut) -> vec3<f32> {
    let to_eye = u.eye - in.world;
    let l = to_eye * inverseSqrt(max(dot(to_eye, to_eye), 1e-30));
    let n = normalize_or(in.normal, l);
    let diffuse = abs(dot(n, l));
    let shade = AMBIENT + (1.0 - AMBIENT) * diffuse;
    let dark = dark_cell_weight(in.world);
    let dim = select(1.0 - u.pattern_contrast * dark, 1.0, u.pattern == PATTERN_NONE);
    var base = u.color;
    var outline = 0.0;
    if u.style == STYLE_SCALAR {
        base = scalar_color(in.scalar, in.nan_corner);
    } else if u.style == STYLE_OWNER {
        base = owner_color(in.owner_one_hot);
        outline = outline_coverage(owner_boundary_px(in.owner_one_hot));
    }
    return mix(base * (shade * dim), OUTLINE_LINEAR_202020, outline);
}

@fragment
fn fs_opaque(in: VertexOut) -> @location(0) vec4<f32> {
    return vec4<f32>(surface(in), 1.0);
}

struct OitOut {
    @location(0) accum: vec4<f32>,
    @location(1) reveal: f32,
};

fn oit_weight(alpha: f32, depth: f32) -> f32 {
    return alpha * clamp(0.03 / (1e-5 + pow(depth, 4.0)), 1e-2, 3e3);
}

@fragment
fn fs_oit(in: VertexOut) -> OitOut {
    let alpha = clamp(u.opacity, 0.0, 1.0);
    let w = oit_weight(alpha, length(in.world - u.eye) / u.oit_depth_unit);
    var out: OitOut;
    out.accum = vec4<f32>(surface(in) * alpha, alpha) * w;
    out.reveal = alpha;
    return out;
}
