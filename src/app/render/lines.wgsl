struct Frame {
    view_proj: mat4x4<f32>,
    viewport: vec2<f32>,
    half_width: f32,
    checker_px: f32,
    checker_dark: vec4<f32>,
    checker_light: vec4<f32>,
    owner_colors: array<vec4<f32>, 3>,
    line_color: vec3<f32>,
    has_line_color: u32,
    checker_origin: vec2<f32>,
};

@group(0) @binding(0) var<uniform> u: Frame;

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec3<f32>,
};

struct QuadCorner {
    end: f32,
    side: f32,
};

const QUAD_CORNERS = array<QuadCorner, 6>(
    QuadCorner(0.0, -1.0),
    QuadCorner(1.0, -1.0),
    QuadCorner(1.0, 1.0),
    QuadCorner(0.0, -1.0),
    QuadCorner(1.0, 1.0),
    QuadCorner(0.0, 1.0),
);

const CULLED_VERTEX: vec4<f32> = vec4<f32>(0.0, 0.0, -1.0, 1.0);

fn clip_to_near_plane(end: vec4<f32>, other: vec4<f32>) -> vec4<f32> {
    if end.z < 0.0 {
        return mix(end, other, end.z / (end.z - other.z));
    }
    return end;
}

@vertex
fn vs_strand(
    @builtin(vertex_index) i: u32,
    @location(0) p0: vec3<f32>,
    @location(1) p1: vec3<f32>,
    @location(2) owner: u32,
    @location(3) takes_fixed_line_color: u32,
) -> VertexOut {
    var out: VertexOut;
    let fixed = takes_fixed_line_color == 1u && u.has_line_color == 1u;
    out.color = select(u.owner_colors[min(owner, OWNER_KO)].rgb, u.line_color, fixed);
    let a_unclipped = u.view_proj * vec4<f32>(p0, 1.0);
    let b_unclipped = u.view_proj * vec4<f32>(p1, 1.0);
    if a_unclipped.z < 0.0 && b_unclipped.z < 0.0 {
        out.clip = CULLED_VERTEX;
        return out;
    }
    let a = clip_to_near_plane(a_unclipped, b_unclipped);
    let b = clip_to_near_plane(b_unclipped, a_unclipped);
    let half_viewport = 0.5 * u.viewport;
    let d = b.xy / b.w * half_viewport - a.xy / a.w * half_viewport;
    let len = length(d);
    let dir = select(vec2<f32>(1.0, 0.0), d / len, len > 1e-6);
    let normal = vec2<f32>(-dir.y, dir.x);
    let corner = QUAD_CORNERS[i];
    let base = select(a, b, corner.end > 0.5);
    let square_cap = dir * (2.0 * corner.end - 1.0);
    let offset_px = (normal * corner.side + square_cap) * u.half_width;
    out.clip = vec4<f32>(base.xy + offset_px / half_viewport * base.w, base.z, base.w);
    return out;
}

@fragment
fn fs_strand(in: VertexOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.color, 1.0);
}

@fragment
fn fs_checker(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let cell = vec2<i32>(floor((pos.xy - u.checker_origin) / u.checker_px));
    let light = ((cell.x + cell.y) & 1) == 1;
    return vec4<f32>(select(u.checker_dark.rgb, u.checker_light.rgb, light), 1.0);
}
