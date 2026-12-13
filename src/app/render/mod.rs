//! Zero-size work never reaches wgpu, which panics on it: a 0-pixel view returns `None` before
//! touching the GPU (no target or OIT texture is created), and an empty mesh removes its layer
//! instead of creating empty buffers.

use crate::app::camera::OrbitCamera;
use crate::app::palette::{
    DivergingScale, LineMode, Palette, Rgb, SequentialScale, SurfacePattern,
};
use crate::mesh::{vertex_normals, Mesh};
use crate::nested::{Owner, Strand};
use glam::{Mat3, Mat4, Vec3};
use std::any::Any;
use std::collections::HashMap;
use std::num::NonZeroU32;
use wgpu::util::DeviceExt;

pub const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// The view egui samples. egui expects gamma-space bytes, so it reads the sRGB bytes raw.
const EGUI_VIEW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const ACCUM_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const REVEAL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
const TRANSLUCENT_BELOW: f32 = 0.999;

pub const BACKGROUND: Rgb = Rgb([0x1E, 0x1E, 0x1E]);
pub const WT_COLOR: Rgb = Rgb([0x00, 0x72, 0xB2]);
pub const KO_COLOR: Rgb = Rgb([0xE6, 0x9F, 0x00]);
pub const SHARED_COLOR: Rgb = Rgb([0xB0, 0xB0, 0xB0]);
pub const OUTLINE_POINTS: f32 = 1.5;

const SHADER: &str = include_str!("mesh.wgsl");
const COMPOSITE_SHADER: &str = include_str!("composite.wgsl");
const LINES_SHADER: &str = include_str!("lines.wgsl");

const OWNERS_BY_ID: [Owner; 3] = [Owner::Shared, Owner::Wt, Owner::Ko];

const _: () = {
    let mut id = 0;
    while id < OWNERS_BY_ID.len() {
        assert!(OWNERS_BY_ID[id] as usize == id);
        id += 1;
    }
};

pub fn owner_scalar(owner: Owner) -> f32 {
    f32::from(owner as u8)
}

fn with_owner_ids(shader: &str) -> String {
    let [shared, wt, ko] = OWNERS_BY_ID.map(|owner| owner as u8);
    format!(
        "const OWNER_SHARED = {shared};\nconst OWNER_WT = {wt};\nconst OWNER_KO = {ko};\n{shader}"
    )
}

const STYLE_SOLID: u32 = 0;
const STYLE_SCALAR: u32 = 1;
const STYLE_OWNER: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayerKey {
    Wt,
    Ko,
    Intersection,
    Union,
}

pub struct Source {
    token: Box<dyn Any>,
    same: fn(&dyn Any, &dyn Any) -> bool,
}

impl Source {
    pub fn of<T: PartialEq + 'static>(token: T) -> Self {
        Source {
            token: Box::new(token),
            same: |a, b| {
                a.downcast_ref::<T>()
                    .is_some_and(|a| b.downcast_ref::<T>() == Some(a))
            },
        }
    }
}

impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        (self.same)(&*self.token, &*other.token)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    Mesh(LayerKey),
    Scalars(LayerKey),
    Strands,
    Crosses,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshUpload {
    AlreadyHeld,
    Uploaded(ScalarsAfter),
    Refused(MeshRefusal),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScalarsAfter {
    Kept,
    Zeroed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshRefusal {
    Empty,
    TooManyTriangles,
    OverBufferLimit { max_bytes: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScalarsUpload {
    AlreadyHeld,
    Written,
    NoLayer,
    WrongCount { values: usize, vertices: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapKind {
    Sequential,
    Diverging,
}

impl MapKind {
    const fn lut_row(self) -> u32 {
        match self {
            MapKind::Sequential => 0,
            MapKind::Diverging => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Style {
    Solid(Rgb),
    Swatch(Swatch),
    Scalar {
        map: MapKind,
        min: f32,
        max: f32,
        contour: Option<f32>,
    },
    Owner {
        outline: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Swatch {
    Wt,
    Ko,
    Overlap,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct LinearPalette {
    wt: [f32; 3],
    ko: [f32; 3],
    overlap: [f32; 3],
    line: Option<[f32; 3]>,
}

impl LinearPalette {
    fn new(p: &Palette) -> Self {
        LinearPalette {
            wt: p.wt.linear(),
            ko: p.ko.linear(),
            overlap: p.overlap.linear(),
            line: match p.lines {
                LineMode::ByAnimal => None,
                LineMode::Fixed(c) => Some(c.linear()),
            },
        }
    }

    fn of_owner(&self, owner: Owner) -> [f32; 3] {
        match owner {
            Owner::Shared => self.overlap,
            Owner::Wt => self.wt,
            Owner::Ko => self.ko,
        }
    }

    fn swatch(&self, s: Swatch) -> [f32; 3] {
        match s {
            Swatch::Wt => self.wt,
            Swatch::Ko => self.ko,
            Swatch::Overlap => self.overlap,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PatternParts {
    pub kind: SurfacePattern,
    pub size: f32,
    pub contrast: f32,
    pub axis: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pattern(PatternParts);

impl Pattern {
    pub const NONE: Pattern = Pattern(PatternParts {
        kind: SurfacePattern::None,
        size: 0.0,
        contrast: 0.0,
        axis: Vec3::X,
    });

    pub fn new(kind: SurfacePattern, size: f32, contrast: f32, axis: Vec3) -> Pattern {
        let sized = size.is_finite() && size > 0.0;
        let stripes_lie_across = match kind {
            SurfacePattern::Stripes => axis.try_normalize().is_some(),
            SurfacePattern::None | SurfacePattern::Checker => true,
        };
        if !(sized && stripes_lie_across) {
            return Pattern::NONE;
        }
        let contrast = if contrast.is_finite() {
            contrast.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Pattern(PatternParts {
            kind,
            size,
            contrast,
            axis,
        })
    }
}

impl std::ops::Deref for Pattern {
    type Target = PatternParts;

    fn deref(&self) -> &PatternParts {
        &self.0
    }
}

#[derive(Clone, Copy)]
pub struct Geometry<'a> {
    pub positions: &'a [Vec3],
    pub normals: &'a [Vec3],
    pub triangles: &'a [[u32; 3]],
}

impl<'a> Geometry<'a> {
    pub fn of(mesh: &'a Mesh, normals: &'a [Vec3]) -> Self {
        Geometry {
            positions: &mesh.positions,
            normals,
            triangles: &mesh.triangles,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerDraw {
    pub key: LayerKey,
    pub model: Mat4,
    pub style: Style,
    pub opacity: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct DrawUniform {
    view_proj: [[f32; 4]; 4],
    model: [[f32; 4]; 4],
    normal_matrix: [[f32; 4]; 4],
    color: [f32; 3],
    opacity: f32,
    eye: [f32; 3],
    style: u32,
    color_ko: [f32; 3],
    lut_row: u32,
    color_shared: [f32; 3],
    contour_spacing: f32,
    range: [f32; 2],
    oit_depth_unit: f32,
    outline_half_px: f32,
    stripe_axis_over_width: [f32; 3],
    pattern: u32,
    pattern_inv_size: f32,
    pattern_contrast: f32,
    pattern_fade_px: f32,
    _pad: f32,
}

const _: () = {
    use std::mem::offset_of;
    assert!(offset_of!(DrawUniform, view_proj) == 0);
    assert!(offset_of!(DrawUniform, model) == 64);
    assert!(offset_of!(DrawUniform, normal_matrix) == 128);
    assert!(offset_of!(DrawUniform, color) == 192);
    assert!(offset_of!(DrawUniform, opacity) == 204);
    assert!(offset_of!(DrawUniform, eye) == 208);
    assert!(offset_of!(DrawUniform, style) == 220);
    assert!(offset_of!(DrawUniform, color_ko) == 224);
    assert!(offset_of!(DrawUniform, lut_row) == 236);
    assert!(offset_of!(DrawUniform, color_shared) == 240);
    assert!(offset_of!(DrawUniform, contour_spacing) == 252);
    assert!(offset_of!(DrawUniform, range) == 256);
    assert!(offset_of!(DrawUniform, oit_depth_unit) == 264);
    assert!(offset_of!(DrawUniform, outline_half_px) == 268);
    assert!(offset_of!(DrawUniform, stripe_axis_over_width) == 272);
    assert!(offset_of!(DrawUniform, pattern) == 284);
    assert!(offset_of!(DrawUniform, pattern_inv_size) == 288);
    assert!(offset_of!(DrawUniform, pattern_contrast) == 292);
    assert!(offset_of!(DrawUniform, pattern_fade_px) == 296);
    assert!(offset_of!(DrawUniform, _pad) == 300);
    assert!(size_of::<DrawUniform>() == 304);
};

const PATTERN_NONE: u32 = 0;
const PATTERN_CHECKER: u32 = 1;
const PATTERN_STRIPES: u32 = 2;

const PATTERN_FADE_PX: f32 = 4.0;

const APPROX_FIT_DISTANCE_IN_RADII: f32 = 4.0;

struct DrawContext<'a> {
    view_proj: Mat4,
    eye: Vec3,
    oit_depth_unit: f32,
    colors: &'a LinearPalette,
    outline_half_px: f32,
    pattern: Pattern,
    pattern_fade_px: f32,
}

struct PatternTerms {
    kind: u32,
    stripe_axis_over_width: [f32; 3],
    inv_size: f32,
    contrast: f32,
}

impl PatternTerms {
    const NONE: PatternTerms = PatternTerms {
        kind: PATTERN_NONE,
        stripe_axis_over_width: [0.0; 3],
        inv_size: 0.0,
        contrast: 0.0,
    };
}

impl DrawContext<'_> {
    fn pattern_terms(&self) -> PatternTerms {
        let p = self.pattern;
        let inv_size = 1.0 / p.size;
        let drawn = |kind, stripe_axis_over_width| PatternTerms {
            kind,
            stripe_axis_over_width,
            inv_size,
            contrast: p.contrast,
        };
        match p.kind {
            SurfacePattern::None => PatternTerms::NONE,
            SurfacePattern::Checker => drawn(PATTERN_CHECKER, [0.0; 3]),
            SurfacePattern::Stripes => {
                drawn(PATTERN_STRIPES, (p.axis.normalize() * inv_size).to_array())
            }
        }
    }
}

impl DrawUniform {
    fn new(ctx: &DrawContext<'_>, draw: &LayerDraw) -> Self {
        let DrawContext {
            view_proj,
            eye,
            oit_depth_unit,
            colors,
            ..
        } = *ctx;
        let normal_matrix = Mat4::from_mat3(Mat3::from_mat4(draw.model).inverse().transpose());
        let pattern = match draw.style {
            Style::Scalar { .. } => PatternTerms::NONE,
            _ => ctx.pattern_terms(),
        };
        let mut u = DrawUniform {
            view_proj: view_proj.to_cols_array_2d(),
            model: draw.model.to_cols_array_2d(),
            normal_matrix: normal_matrix.to_cols_array_2d(),
            color: linear_rgb(SHARED_COLOR),
            opacity: draw.opacity,
            eye: eye.to_array(),
            style: STYLE_SOLID,
            color_ko: [0.0; 3],
            lut_row: 0,
            color_shared: [0.0; 3],
            contour_spacing: 0.0,
            range: [0.0, 1.0],
            oit_depth_unit,
            outline_half_px: 0.0,
            stripe_axis_over_width: pattern.stripe_axis_over_width,
            pattern: pattern.kind,
            pattern_inv_size: pattern.inv_size,
            pattern_contrast: pattern.contrast,
            pattern_fade_px: ctx.pattern_fade_px,
            _pad: 0.0,
        };
        match draw.style {
            Style::Solid(c) => u.color = linear_rgb(c),
            Style::Swatch(s) => u.color = colors.swatch(s),
            Style::Scalar {
                map,
                min,
                max,
                contour,
            } => {
                u.style = STYLE_SCALAR;
                u.lut_row = map.lut_row();
                u.range = [min, max];
                u.contour_spacing = contour.unwrap_or(0.0);
            }
            Style::Owner { outline } => {
                u.style = STYLE_OWNER;
                u.color = colors.wt;
                u.color_ko = colors.ko;
                u.color_shared = colors.overlap;
                if outline {
                    u.outline_half_px = ctx.outline_half_px;
                }
            }
        }
        u
    }
}

struct Layer {
    geometry: wgpu::Buffer,
    scalars: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    vertex_count: usize,
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrandDraw {
    pub width_px: f32,
    pub on_top: bool,
    pub show_strands: bool,
    pub show_crosses: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    pub size_px: [u32; 2],
    pub layers: Vec<LayerDraw>,
    pub strands: StrandDraw,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Background {
    #[default]
    Plain,
    Checker {
        square_px: f32,
        origin_px: [f32; 2],
    },
    White,
}

#[derive(Clone, Copy)]
struct Backdrop {
    clear: Rgb,
    checker: bool,
}

pub const WHITE_BACKGROUND: Rgb = Rgb([0xFF, 0xFF, 0xFF]);

impl Background {
    pub fn clear_color(self) -> Rgb {
        match self {
            Background::White => WHITE_BACKGROUND,
            Background::Plain | Background::Checker { .. } => BACKGROUND,
        }
    }
}

pub const CHECKER_POINTS: f32 = 16.0;
pub const CHECKER_LIGHT: Rgb = Rgb([0x2A, 0x2A, 0x2A]);
pub const EXPORT_SCALE: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
struct FrameStyle {
    strands: StrandDraw,
    background: Background,
    scale: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct SegmentInstance {
    from: [f32; 3],
    to: [f32; 3],
    owner: u32,
    takes_fixed_line_color: u32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FrameUniform {
    view_proj: [[f32; 4]; 4],
    viewport: [f32; 2],
    half_width: f32,
    checker_px: f32,
    checker_dark: [f32; 4],
    checker_light: [f32; 4],
    owner_colors: [[f32; 4]; 3],
    line_color: [f32; 3],
    has_line_color: u32,
    checker_origin: [f32; 2],
    _pad: [f32; 2],
}

const _: () = {
    use std::mem::offset_of;
    assert!(offset_of!(FrameUniform, view_proj) == 0);
    assert!(offset_of!(FrameUniform, viewport) == 64);
    assert!(offset_of!(FrameUniform, half_width) == 72);
    assert!(offset_of!(FrameUniform, checker_px) == 76);
    assert!(offset_of!(FrameUniform, checker_dark) == 80);
    assert!(offset_of!(FrameUniform, checker_light) == 96);
    assert!(offset_of!(FrameUniform, owner_colors) == 112);
    assert!(offset_of!(FrameUniform, line_color) == 160);
    assert!(offset_of!(FrameUniform, has_line_color) == 172);
    assert!(offset_of!(FrameUniform, checker_origin) == 176);
    assert!(offset_of!(FrameUniform, _pad) == 184);
    assert!(size_of::<FrameUniform>() == 192);
};

struct StrandLayer {
    instances: wgpu::Buffer,
    count: u32,
}

struct Target {
    size: [u32; 2],
    color: wgpu::Texture,
    color_view: wgpu::TextureView,
    egui_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    accum_view: wgpu::TextureView,
    reveal_view: wgpu::TextureView,
    composite_bind: wgpu::BindGroup,
    egui_stale: bool,
}

pub struct SceneRenderer {
    opaque_pipeline: wgpu::RenderPipeline,
    oit_pipeline: wgpu::RenderPipeline,
    composite_pipeline: wgpu::RenderPipeline,
    strands_pipeline: wgpu::RenderPipeline,
    strands_on_top_pipeline: wgpu::RenderPipeline,
    checker_pipeline: wgpu::RenderPipeline,
    frame_uniform: wgpu::Buffer,
    frame_bind: wgpu::BindGroup,
    strands: Option<StrandLayer>,
    crosses: Option<StrandLayer>,
    draw_layout: wgpu::BindGroupLayout,
    composite_layout: wgpu::BindGroupLayout,
    lut: wgpu::Texture,
    lut_view: wgpu::TextureView,
    scales: (DivergingScale, SequentialScale),
    scales_on_gpu: (DivergingScale, SequentialScale),
    colors: LinearPalette,
    palette: Palette,
    pattern: Pattern,
    pixels_per_point: f32,
    layers: HashMap<LayerKey, Layer>,
    sources: HashMap<Slot, Source>,
    target: Option<Target>,
    texture_id: Option<egui::TextureId>,
    version: u64,
    #[cfg(test)]
    uploads: u32,
}

impl SceneRenderer {
    pub fn new(rs: &egui_wgpu::RenderState) -> Self {
        Self::with_device(&rs.device, &rs.queue)
    }

    fn with_device(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("scene-mesh-shader"),
            source: wgpu::ShaderSource::Wgsl(with_owner_ids(SHADER).into()),
        });
        let composite_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("scene-composite-shader"),
            source: wgpu::ShaderSource::Wgsl(COMPOSITE_SHADER.into()),
        });
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene-draw-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<DrawUniform>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let scales = (DivergingScale::RedBlue, SequentialScale::Viridis);
        let lut = create_lut(device, queue, scales);
        let lut_view = lut.create_view(&wgpu::TextureViewDescriptor::default());
        let mesh_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene-mesh-pipeline-layout"),
            bind_group_layouts: &[Some(&draw_layout)],
            immediate_size: 0,
        });
        let opaque_pipeline = mesh_pipeline(
            device,
            &mesh_layout,
            &shader,
            MeshPass::Opaque,
            &[Some(wgpu::ColorTargetState {
                format: COLOR_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        );
        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let reveal = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::OneMinusSrc,
            operation: wgpu::BlendOperation::Add,
        };
        let oit_pipeline = mesh_pipeline(
            device,
            &mesh_layout,
            &shader,
            MeshPass::Oit,
            &[
                Some(wgpu::ColorTargetState {
                    format: ACCUM_FORMAT,
                    blend: Some(wgpu::BlendState {
                        color: add,
                        alpha: add,
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                }),
                Some(wgpu::ColorTargetState {
                    format: REVEAL_FORMAT,
                    blend: Some(wgpu::BlendState {
                        color: reveal,
                        alpha: reveal,
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                }),
            ],
        );

        let oit_texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let composite_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene-composite-layout"),
            entries: &[oit_texture(0), oit_texture(1)],
        });
        let composite_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("scene-composite-pipeline-layout"),
                bind_group_layouts: &[Some(&composite_layout)],
                immediate_size: 0,
            });
        let composite_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("scene-composite"),
            layout: Some(&composite_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &composite_shader,
                entry_point: Some("vs_fullscreen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &composite_shader,
                entry_point: Some("fs_composite"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: COLOR_FORMAT,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::COLOR,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene-frame-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(size_of::<FrameUniform>() as u64),
                },
                count: None,
            }],
        });
        let frame_uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene-frame-uniform"),
            size: size_of::<FrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene-frame-bind"),
            layout: &frame_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_uniform.as_entire_binding(),
            }],
        });
        let screen = ScreenPipelines::new(device, &frame_layout, &composite_shader);
        SceneRenderer {
            opaque_pipeline,
            oit_pipeline,
            composite_pipeline,
            strands_pipeline: screen.pipeline(ScreenPass::Strands),
            strands_on_top_pipeline: screen.pipeline(ScreenPass::StrandsOnTop),
            checker_pipeline: screen.pipeline(ScreenPass::Checker),
            frame_uniform,
            frame_bind,
            strands: None,
            crosses: None,
            draw_layout,
            composite_layout,
            lut,
            lut_view,
            scales,
            scales_on_gpu: scales,
            colors: LinearPalette::new(&Palette::default()),
            palette: Palette::default(),
            pattern: Pattern::NONE,
            pixels_per_point: 1.0,
            layers: HashMap::new(),
            sources: HashMap::new(),
            target: None,
            texture_id: None,
            version: 0,
            #[cfg(test)]
            uploads: 0,
        }
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn set_palette(&mut self, palette: &Palette) {
        if self.palette != *palette {
            self.palette = *palette;
            self.colors = LinearPalette::new(palette);
            self.version += 1;
        }
    }

    pub fn palette(&self) -> &Palette {
        &self.palette
    }

    pub fn set_pattern(&mut self, pattern: Pattern) {
        if self.pattern != pattern {
            self.pattern = pattern;
            self.version += 1;
        }
    }

    pub fn pattern(&self) -> Pattern {
        self.pattern
    }

    pub fn set_luts(&mut self, diverging: DivergingScale, sequential: SequentialScale) {
        if self.scales != (diverging, sequential) {
            self.scales = (diverging, sequential);
            self.version += 1;
        }
    }

    pub fn set_pixels_per_point(&mut self, ppp: f32) {
        if ppp.is_finite() && ppp > 0.0 {
            self.pixels_per_point = ppp;
        }
    }

    pub fn pixels_per_point(&self) -> f32 {
        self.pixels_per_point
    }

    fn count_upload(&mut self) {
        #[cfg(test)]
        {
            self.uploads += 1;
        }
    }

    fn refill(&mut self, slot: Slot, source: Source) -> bool {
        if self.sources.get(&slot) == Some(&source) {
            return false;
        }
        self.sources.insert(slot, source);
        true
    }

    pub fn upload(
        &mut self,
        rs: &egui_wgpu::RenderState,
        key: LayerKey,
        source: Source,
        mesh: Geometry<'_>,
    ) -> MeshUpload {
        if !self.refill(Slot::Mesh(key), source) {
            return MeshUpload::AlreadyHeld;
        }
        self.upload_with(&rs.device, key, mesh)
    }

    fn upload_with(
        &mut self,
        device: &wgpu::Device,
        key: LayerKey,
        mesh: Geometry<'_>,
    ) -> MeshUpload {
        self.version += 1;
        let replaced = self.layers.remove(&key);
        let scalars_source = self.sources.remove(&Slot::Scalars(key));
        if mesh.triangles.is_empty() || mesh.positions.is_empty() {
            return MeshUpload::Refused(MeshRefusal::Empty);
        }
        let n = mesh.positions.len();
        let max_bytes = device.limits().max_buffer_size;
        let geometry_bytes = (n * size_of::<Vertex>()) as u64;
        let index_bytes = size_of_val(mesh.triangles) as u64;
        let Ok(index_count) = u32::try_from(mesh.triangles.len() * 3) else {
            return MeshUpload::Refused(MeshRefusal::TooManyTriangles);
        };
        if geometry_bytes.max(index_bytes) > max_bytes {
            return MeshUpload::Refused(MeshRefusal::OverBufferLimit { max_bytes });
        }
        let recomputed;
        let normals = if mesh.normals.len() == n {
            mesh.normals
        } else {
            recomputed = vertex_normals(mesh.positions, mesh.triangles);
            &recomputed
        };
        let vertices: Vec<Vertex> = mesh
            .positions
            .iter()
            .zip(normals)
            .map(|(p, nrm)| Vertex {
                position: p.to_array(),
                normal: nrm.to_array(),
            })
            .collect();
        let geometry = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scene-geometry"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scene-indices"),
            contents: bytemuck::cast_slice(mesh.triangles),
            usage: wgpu::BufferUsages::INDEX,
        });
        let (scalars, scalars_after) = match replaced {
            Some(layer) if layer.vertex_count == n => {
                if let Some(source) = scalars_source {
                    self.sources.insert(Slot::Scalars(key), source);
                }
                (layer.scalars, ScalarsAfter::Kept)
            }
            // wgpu zero-fills new buffers, so scalars default to 0.
            _ => (
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("scene-scalars"),
                    size: (n * size_of::<f32>()) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                ScalarsAfter::Zeroed,
            ),
        };
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene-draw-uniform"),
            size: size_of::<DrawUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene-draw-bind"),
            layout: &self.draw_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&self.lut_view),
                },
            ],
        });
        self.count_upload();
        self.layers.insert(
            key,
            Layer {
                geometry,
                scalars,
                indices,
                index_count,
                vertex_count: n,
                uniform,
                bind_group,
            },
        );
        MeshUpload::Uploaded(scalars_after)
    }

    pub fn has_layer(&self, key: LayerKey) -> bool {
        self.layers.contains_key(&key)
    }

    pub fn set_scalars<V: AsRef<[f32]>>(
        &mut self,
        rs: &egui_wgpu::RenderState,
        key: LayerKey,
        source: Source,
        values: impl FnOnce() -> V,
    ) -> ScalarsUpload {
        if !self.refill(Slot::Scalars(key), source) {
            return ScalarsUpload::AlreadyHeld;
        }
        self.set_scalars_with(&rs.queue, key, values().as_ref())
    }

    fn set_scalars_with(
        &mut self,
        queue: &wgpu::Queue,
        key: LayerKey,
        values: &[f32],
    ) -> ScalarsUpload {
        let Some(layer) = self.layers.get(&key) else {
            return ScalarsUpload::NoLayer;
        };
        if values.len() != layer.vertex_count {
            return ScalarsUpload::WrongCount {
                values: values.len(),
                vertices: layer.vertex_count,
            };
        }
        queue.write_buffer(&layer.scalars, 0, bytemuck::cast_slice(values));
        self.version += 1;
        ScalarsUpload::Written
    }

    pub fn remove(&mut self, key: LayerKey) {
        self.sources.remove(&Slot::Mesh(key));
        self.sources.remove(&Slot::Scalars(key));
        if self.layers.remove(&key).is_some() {
            self.version += 1;
        }
    }

    pub fn remove_lines(&mut self) {
        self.sources.remove(&Slot::Strands);
        self.sources.remove(&Slot::Crosses);
        if self.strands.take().is_some() | self.crosses.take().is_some() {
            self.version += 1;
        }
    }

    pub fn set_strands(&mut self, rs: &egui_wgpu::RenderState, source: Source, strands: &[Strand]) {
        if self.refill(Slot::Strands, source) {
            self.set_strands_with(&rs.device, strands);
        }
    }

    fn set_strands_with(&mut self, device: &wgpu::Device, strands: &[Strand]) {
        self.version += 1;
        self.strands = segment_layer(device, strands, true, "scene-strands");
        if self.strands.is_some() {
            self.count_upload();
        }
    }

    pub fn set_crosses(&mut self, rs: &egui_wgpu::RenderState, source: Source, crosses: &[Strand]) {
        if self.refill(Slot::Crosses, source) {
            self.set_crosses_with(&rs.device, crosses);
        }
    }

    fn set_crosses_with(&mut self, device: &wgpu::Device, crosses: &[Strand]) {
        self.version += 1;
        self.crosses = segment_layer(device, crosses, false, "scene-crosses");
        if self.crosses.is_some() {
            self.count_upload();
        }
    }

    pub fn paint(
        &mut self,
        rs: &egui_wgpu::RenderState,
        size_px: [u32; 2],
        cam: &OrbitCamera,
        layers: &[LayerDraw],
        strands: StrandDraw,
        background: Background,
    ) -> Option<egui::TextureId> {
        let style = FrameStyle {
            strands,
            background,
            scale: 1.0,
        };
        self.render_to(&rs.device, &rs.queue, size_px, cam, layers, style)?;
        let target = self.target.as_mut()?;
        if target.egui_stale {
            let mut egui_renderer = rs.renderer.write();
            let id = match self.texture_id {
                Some(id) => {
                    egui_renderer.update_egui_texture_from_wgpu_texture(
                        &rs.device,
                        &target.egui_view,
                        wgpu::FilterMode::Linear,
                        id,
                    );
                    id
                }
                None => egui_renderer.register_native_texture(
                    &rs.device,
                    &target.egui_view,
                    wgpu::FilterMode::Linear,
                ),
            };
            self.texture_id = Some(id);
            target.egui_stale = false;
        }
        self.texture_id
    }

    pub fn render_rgba(
        &mut self,
        rs: &egui_wgpu::RenderState,
        size_px: [u32; 2],
        cam: &OrbitCamera,
        layers: &[LayerDraw],
        strands: StrandDraw,
        background: Background,
    ) -> Option<image::RgbaImage> {
        self.render_rgba_shrunk(rs, size_px, cam, layers, strands, background, 1.0)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_rgba_shrunk(
        &mut self,
        rs: &egui_wgpu::RenderState,
        size_px: [u32; 2],
        cam: &OrbitCamera,
        layers: &[LayerDraw],
        strands: StrandDraw,
        background: Background,
        shrink: f32,
    ) -> Option<image::RgbaImage> {
        let style = FrameStyle {
            strands,
            background,
            scale: EXPORT_SCALE as f32 * shrink,
        };
        let view_target = self.target.take();
        let image = self.render_rgba_with(&rs.device, &rs.queue, size_px, cam, layers, style);
        self.target = view_target;
        image
    }

    pub fn render_shots(
        &mut self,
        rs: &egui_wgpu::RenderState,
        pixels_per_point: f32,
        shrink: f32,
        cam: &OrbitCamera,
        background: Background,
        shots: &[Shot],
    ) -> Option<Vec<image::RgbaImage>> {
        let view = self.pixels_per_point;
        self.set_pixels_per_point(pixels_per_point);
        let images = shots
            .iter()
            .map(|shot| {
                self.render_rgba_shrunk(
                    rs,
                    shot.size_px,
                    cam,
                    &shot.layers,
                    shot.strands,
                    background,
                    shrink,
                )
            })
            .collect();
        self.pixels_per_point = view;
        images
    }

    fn render_rgba_with(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size_px: [u32; 2],
        cam: &OrbitCamera,
        layers: &[LayerDraw],
        style: FrameStyle,
    ) -> Option<image::RgbaImage> {
        self.render_to(device, queue, size_px, cam, layers, style)?;
        self.read_back(device, queue)
    }

    fn render_to(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size_px: [u32; 2],
        cam: &OrbitCamera,
        layers: &[LayerDraw],
        style: FrameStyle,
    ) -> Option<()> {
        let [Some(w), Some(h)] = size_px.map(NonZeroU32::new) else {
            return None;
        };
        let max = NonZeroU32::new(device.limits().max_texture_dimension_2d)?;
        let target_size = [w.min(max), h.min(max)];
        self.ensure_target(device, target_size);
        let size = target_size.map(NonZeroU32::get);

        if self.scales_on_gpu != self.scales {
            write_lut(queue, &self.lut, self.scales);
            self.scales_on_gpu = self.scales;
        }
        let scale = if style.scale.is_finite() && style.scale > 0.0 {
            style.scale
        } else {
            1.0
        };
        let view_proj = cam.proj(size[0] as f32 / size[1] as f32) * cam.view();
        let eye = cam.eye();
        let ctx = DrawContext {
            view_proj,
            eye,
            oit_depth_unit: APPROX_FIT_DISTANCE_IN_RADII * cam.fitted_radius().max(1e-30),
            colors: &self.colors,
            outline_half_px: 0.5 * OUTLINE_POINTS * self.pixels_per_point * scale,
            pattern: self.pattern,
            pattern_fade_px: PATTERN_FADE_PX * scale,
        };
        let (opaque, translucent) = self.stage_layer_uniforms(queue, &ctx, layers);

        let width = style.strands.width_px * scale;
        let width_ok = width.is_finite() && width > 0.0;
        let strands = self
            .strands
            .as_ref()
            .filter(|_| width_ok && style.strands.show_strands);
        let crosses = self
            .crosses
            .as_ref()
            .filter(|_| width_ok && style.strands.show_crosses);
        let (checker_px, checker_origin) = match style.background {
            Background::Checker {
                square_px,
                origin_px,
            } => (
                Some(square_px * scale).filter(|px| px.is_finite() && *px > 0.0),
                origin_px.map(|v| v * scale),
            ),
            Background::Plain | Background::White => (None, [0.0; 2]),
        };
        let checker = checker_px.is_some();
        if strands.is_some() || crosses.is_some() || checker {
            let shade = |c: Rgb| {
                let [r, g, b] = linear_rgb(c);
                [r, g, b, 1.0]
            };
            let c = &self.colors;
            let rgba = |[r, g, b]: [f32; 3], a| [r, g, b, a];
            let uniform = FrameUniform {
                view_proj: view_proj.to_cols_array_2d(),
                viewport: size.map(|v| v as f32),
                half_width: if width_ok { 0.5 * width } else { 0.0 },
                checker_px: checker_px.unwrap_or(1.0),
                checker_dark: shade(BACKGROUND),
                checker_light: shade(CHECKER_LIGHT),
                owner_colors: OWNERS_BY_ID.map(|owner| rgba(c.of_owner(owner), 1.0)),
                line_color: c.line.unwrap_or([0.0; 3]),
                has_line_color: u32::from(c.line.is_some()),
                checker_origin,
                _pad: [0.0; 2],
            };
            queue.write_buffer(&self.frame_uniform, 0, bytemuck::bytes_of(&uniform));
        }
        let on_top = style.strands.on_top;

        let target = self.target.as_ref()?;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("scene-encoder"),
        });
        self.encode_opaque_pass(
            &mut encoder,
            target,
            Backdrop {
                clear: style.background.clear_color(),
                checker,
            },
            &opaque,
            strands.filter(|_| !on_top),
            crosses,
        );
        if !translucent.is_empty() {
            self.encode_oit_accumulate_pass(&mut encoder, target, &translucent);
            self.encode_composite_pass(&mut encoder, target);
        }
        if let Some(strands) = strands.filter(|_| on_top) {
            self.encode_strands_on_top_pass(&mut encoder, target, strands);
        }
        queue.submit(std::iter::once(encoder.finish()));
        Some(())
    }

    fn stage_layer_uniforms(
        &self,
        queue: &wgpu::Queue,
        ctx: &DrawContext<'_>,
        draws: &[LayerDraw],
    ) -> (Vec<&Layer>, Vec<&Layer>) {
        let mut opaque = Vec::with_capacity(draws.len());
        let mut translucent = Vec::with_capacity(draws.len());
        let mut seen: Vec<LayerKey> = Vec::with_capacity(draws.len());
        for draw in draws {
            if seen.contains(&draw.key) {
                continue;
            }
            seen.push(draw.key);
            let Some(layer) = self.layers.get(&draw.key) else {
                continue;
            };
            if draw.opacity.is_nan() || draw.opacity <= 0.0 {
                continue;
            }
            let uniform = DrawUniform::new(ctx, draw);
            queue.write_buffer(&layer.uniform, 0, bytemuck::bytes_of(&uniform));
            if draw.opacity < TRANSLUCENT_BELOW {
                translucent.push(layer);
            } else {
                opaque.push(layer);
            }
        }
        (opaque, translucent)
    }

    fn encode_opaque_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &Target,
        backdrop: Backdrop,
        layers: &[&Layer],
        strands: Option<&StrandLayer>,
        crosses: Option<&StrandLayer>,
    ) {
        let Backdrop { clear, checker } = backdrop;
        let bg = linear_rgb(clear).map(f64::from);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene-opaque-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.color_view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: bg[0],
                        g: bg[1],
                        b: bg[2],
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &target.depth_view,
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
        if checker {
            pass.set_pipeline(&self.checker_pipeline);
            pass.set_bind_group(0, &self.frame_bind, &[]);
            pass.draw(0..3, 0..1);
        }
        draw_layers(&mut pass, &self.opaque_pipeline, layers);
        if let Some(strands) = strands {
            self.draw_strands(&mut pass, &self.strands_pipeline, strands);
        }
        if let Some(crosses) = crosses {
            self.draw_strands(&mut pass, &self.strands_pipeline, crosses);
        }
    }

    fn encode_oit_accumulate_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &Target,
        layers: &[&Layer],
    ) {
        let attachment = |view, clear| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear),
                    store: wgpu::StoreOp::Store,
                },
            })
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene-oit-pass"),
            color_attachments: &[
                attachment(&target.accum_view, wgpu::Color::TRANSPARENT),
                attachment(&target.reveal_view, wgpu::Color::WHITE),
            ],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &target.depth_view,
                depth_ops: None,
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        draw_layers(&mut pass, &self.oit_pipeline, layers);
    }

    fn encode_composite_pass(&self, encoder: &mut wgpu::CommandEncoder, target: &Target) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene-composite-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.color_view,
                resolve_target: None,
                depth_slice: None,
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
        pass.set_pipeline(&self.composite_pipeline);
        pass.set_bind_group(0, &target.composite_bind, &[]);
        pass.draw(0..3, 0..1);
    }

    fn encode_strands_on_top_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &Target,
        strands: &StrandLayer,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene-strands-on-top-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.color_view,
                resolve_target: None,
                depth_slice: None,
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
        self.draw_strands(&mut pass, &self.strands_on_top_pipeline, strands);
    }

    fn draw_strands(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pipeline: &wgpu::RenderPipeline,
        strands: &StrandLayer,
    ) {
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &self.frame_bind, &[]);
        pass.set_vertex_buffer(0, strands.instances.slice(..));
        pass.draw(0..6, 0..strands.count);
    }

    fn ensure_target(&mut self, device: &wgpu::Device, size: [NonZeroU32; 2]) {
        let size = size.map(NonZeroU32::get);
        if self.target.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        let extent = wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        let color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scene-color"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[EGUI_VIEW_FORMAT],
        });
        let color_view = color.create_view(&wgpu::TextureViewDescriptor::default());
        let egui_view = color.create_view(&wgpu::TextureViewDescriptor {
            format: Some(EGUI_VIEW_FORMAT),
            ..Default::default()
        });
        let plain_view = |label, format, usage| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: extent,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let depth_view = plain_view(
            "scene-depth",
            DEPTH_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let oit_usage =
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let accum_view = plain_view("scene-oit-accum", ACCUM_FORMAT, oit_usage);
        let reveal_view = plain_view("scene-oit-reveal", REVEAL_FORMAT, oit_usage);
        let composite_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene-composite-bind"),
            layout: &self.composite_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&accum_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&reveal_view),
                },
            ],
        });
        self.target = Some(Target {
            size,
            color,
            color_view,
            egui_view,
            depth_view,
            accum_view,
            reveal_view,
            composite_bind,
            egui_stale: true,
        });
    }

    fn read_back(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Option<image::RgbaImage> {
        let target = self.target.as_ref()?;
        let [w, h] = target.size;
        let row = 4 * w;
        let padded =
            row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene-readback"),
            size: u64::from(padded) * u64::from(h),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("scene-readback-encoder"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target.color,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(std::iter::once(encoder.finish()));

        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        if let Err(e) = device.poll(wgpu::PollType::wait_indefinitely()) {
            log::warn!("reading the 3D view back failed: {e}");
            return None;
        }
        rx.recv().ok()?.ok()?;
        let pixels = {
            let data = slice.get_mapped_range();
            let mut pixels = Vec::with_capacity(row as usize * h as usize);
            for line in data.chunks_exact(padded as usize) {
                pixels.extend_from_slice(&line[..row as usize]);
            }
            pixels
        };
        buffer.unmap();
        image::RgbaImage::from_raw(w, h, pixels)
    }

    #[cfg(test)]
    pub(crate) fn headless() -> Option<(SceneRenderer, wgpu::Device, wgpu::Queue)> {
        let (_adapter, device, queue) = headless_device()?;
        let renderer = SceneRenderer::with_device(&device, &queue);
        Some((renderer, device, queue))
    }

    #[cfg(test)]
    fn segment_count(&self) -> u32 {
        self.strands.as_ref().map_or(0, |s| s.count)
    }

    #[cfg(test)]
    pub(crate) fn cross_count(&self) -> u32 {
        self.crosses.as_ref().map_or(0, |s| s.count)
    }

    #[cfg(test)]
    pub(crate) fn uploads(&self) -> u32 {
        self.uploads
    }

    #[cfg(test)]
    pub(crate) fn holds(&self, slot: Slot, source: &Source) -> bool {
        self.sources.get(&slot) == Some(source)
    }

    #[cfg(test)]
    fn has_target(&self) -> bool {
        self.target.is_some()
    }

    #[cfg(test)]
    fn texture_id(&self) -> Option<egui::TextureId> {
        self.texture_id
    }

    #[cfg(test)]
    fn target_size(&self) -> Option<[u32; 2]> {
        self.target.as_ref().map(|t| t.size)
    }
}

#[derive(Clone, Copy)]
enum MeshPass {
    Opaque,
    Oit,
}

fn two_sided() -> wgpu::PrimitiveState {
    wgpu::PrimitiveState {
        cull_mode: None,
        ..Default::default()
    }
}

fn mesh_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    pass: MeshPass,
    targets: &[Option<wgpu::ColorTargetState>],
) -> wgpu::RenderPipeline {
    let (label, fragment_entry, depth_write) = match pass {
        MeshPass::Opaque => ("scene-mesh-opaque", "fs_opaque", true),
        MeshPass::Oit => ("scene-mesh-oit", "fs_oit", false),
    };
    let geometry_attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
    let scalar_attrs = wgpu::vertex_attr_array![2 => Float32];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &[
                wgpu::VertexBufferLayout {
                    array_stride: size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &geometry_attrs,
                },
                wgpu::VertexBufferLayout {
                    array_stride: size_of::<f32>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &scalar_attrs,
                },
            ],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment_entry),
            targets,
            compilation_options: Default::default(),
        }),
        primitive: two_sided(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(depth_write),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

#[derive(Clone, Copy)]
enum ScreenPass {
    Strands,
    StrandsOnTop,
    Checker,
}

struct ScreenPipelines<'a> {
    device: &'a wgpu::Device,
    shader: wgpu::ShaderModule,
    fullscreen_shader: &'a wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
}

impl<'a> ScreenPipelines<'a> {
    fn new(
        device: &'a wgpu::Device,
        bind_layout: &wgpu::BindGroupLayout,
        fullscreen_shader: &'a wgpu::ShaderModule,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("scene-lines-shader"),
            source: wgpu::ShaderSource::Wgsl(with_owner_ids(LINES_SHADER).into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene-lines-pipeline-layout"),
            bind_group_layouts: &[Some(bind_layout)],
            immediate_size: 0,
        });
        ScreenPipelines {
            device,
            shader,
            fullscreen_shader,
            layout,
        }
    }

    fn pipeline(&self, pass: ScreenPass) -> wgpu::RenderPipeline {
        let attrs =
            wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Uint32, 3 => Uint32];
        let segments = [wgpu::VertexBufferLayout {
            array_stride: size_of::<SegmentInstance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &attrs,
        }];
        let depth = |write, compare| {
            Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(write),
                depth_compare: Some(compare),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            })
        };
        let (label, vertex_entry, fragment_entry, buffers, depth_stencil): (_, _, _, &[_], _) =
            match pass {
                ScreenPass::Strands => (
                    "scene-strands",
                    "vs_strand",
                    "fs_strand",
                    &segments,
                    depth(true, wgpu::CompareFunction::Less),
                ),
                ScreenPass::StrandsOnTop => (
                    "scene-strands-on-top",
                    "vs_strand",
                    "fs_strand",
                    &segments,
                    None,
                ),
                ScreenPass::Checker => (
                    "scene-checker",
                    "vs_fullscreen",
                    "fs_checker",
                    &[],
                    depth(false, wgpu::CompareFunction::Always),
                ),
            };
        let vertex_module = match pass {
            ScreenPass::Strands | ScreenPass::StrandsOnTop => &self.shader,
            ScreenPass::Checker => self.fullscreen_shader,
        };
        self.device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&self.layout),
                vertex: wgpu::VertexState {
                    module: vertex_module,
                    entry_point: Some(vertex_entry),
                    buffers,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &self.shader,
                    entry_point: Some(fragment_entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: COLOR_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
    }
}

fn draw_layers(
    pass: &mut wgpu::RenderPass<'_>,
    pipeline: &wgpu::RenderPipeline,
    layers: &[&Layer],
) {
    pass.set_pipeline(pipeline);
    for layer in layers {
        pass.set_bind_group(0, &layer.bind_group, &[]);
        pass.set_vertex_buffer(0, layer.geometry.slice(..));
        pass.set_vertex_buffer(1, layer.scalars.slice(..));
        pass.set_index_buffer(layer.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..layer.index_count, 0, 0..1);
    }
}

fn segment_layer(
    device: &wgpu::Device,
    strands: &[Strand],
    takes_fixed_line_color: bool,
    label: &str,
) -> Option<StrandLayer> {
    let segments: usize = strands
        .iter()
        .map(|s| s.points.len().saturating_sub(1))
        .sum();
    if segments == 0 {
        return None;
    }
    let Ok(count) = u32::try_from(segments) else {
        log::warn!("{label}: too many segments to draw: {segments}");
        return None;
    };
    if (segments * size_of::<SegmentInstance>()) as u64 > device.limits().max_buffer_size {
        log::warn!("{label}: {segments} segments exceed the GPU buffer limit");
        return None;
    }
    let mut instances: Vec<SegmentInstance> = Vec::with_capacity(segments);
    for strand in strands {
        let owner = Owner::from(strand.colour) as u32;
        instances.extend(strand.points.windows(2).map(|w| SegmentInstance {
            from: w[0].to_array(),
            to: w[1].to_array(),
            owner,
            takes_fixed_line_color: u32::from(takes_fixed_line_color),
        }));
    }
    let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: bytemuck::cast_slice(&instances),
        usage: wgpu::BufferUsages::VERTEX,
    });
    Some(StrandLayer {
        instances: buffer,
        count,
    })
}

fn lut_rows((diverging, sequential): (DivergingScale, SequentialScale)) -> [[[u8; 4]; 256]; 2] {
    use crate::app::colormap::{lut_diverging, lut_sequential};
    let mut rows = [[[0; 4]; 256]; 2];
    rows[MapKind::Sequential.lut_row() as usize] = lut_sequential(sequential);
    rows[MapKind::Diverging.lut_row() as usize] = lut_diverging(diverging);
    rows
}

fn create_lut(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scales: (DivergingScale, SequentialScale),
) -> wgpu::Texture {
    device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
            label: Some("scene-colormaps"),
            size: LUT_EXTENT,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        bytemuck::cast_slice(&lut_rows(scales)),
    )
}

fn write_lut(queue: &wgpu::Queue, lut: &wgpu::Texture, scales: (DivergingScale, SequentialScale)) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: lut,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        bytemuck::cast_slice(&lut_rows(scales)),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(256 * 4),
            rows_per_image: Some(2),
        },
        LUT_EXTENT,
    );
}

const LUT_EXTENT: wgpu::Extent3d = wgpu::Extent3d {
    width: 256,
    height: 2,
    depth_or_array_layers: 1,
};

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_rgb(c: Rgb) -> [f32; 3] {
    c.0.map(|v| srgb_to_linear(f32::from(v) / 255.0))
}

#[cfg(test)]
fn headless_device() -> Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
    // The NVIDIA Vulkan driver can crash when two threads create or destroy instances at once,
    // and tests run in parallel: they share one instance and make their devices one at a time.
    static INSTANCE: std::sync::OnceLock<wgpu::Instance> = std::sync::OnceLock::new();
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let instance = INSTANCE.get_or_init(|| {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::PRIMARY;
        wgpu::Instance::new(desc)
    });
    let _turn = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .ok()?;
    let info = adapter.get_info();
    eprintln!("GPU test adapter: {} ({:?})", info.name, info.backend);
    let eframe_device = egui_wgpu::WgpuSetupCreateNew::without_display_handle().device_descriptor;
    let (device, queue) =
        pollster::block_on(adapter.request_device(&eframe_device(&adapter))).ok()?;
    Some((adapter, device, queue))
}

#[cfg(test)]
pub(crate) fn headless_render_state() -> Option<egui_wgpu::RenderState> {
    let (adapter, device, queue) = headless_device()?;
    let renderer = egui_wgpu::Renderer::new(
        &device,
        wgpu::TextureFormat::Rgba8Unorm,
        egui_wgpu::RendererOptions::default(),
    );
    Some(egui_wgpu::RenderState {
        adapter: adapter.clone(),
        available_adapters: vec![adapter],
        device,
        queue,
        target_format: wgpu::TextureFormat::Rgba8Unorm,
        renderer: std::sync::Arc::new(egui::mutex::RwLock::new(renderer)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::camera::Axis;
    use crate::app::palette::DEFAULT_PATTERN_CONTRAST;
    use crate::nested::Animal;
    use crate::test_support::{cube, fan, BOX_QUADS};

    const fn opaque(c: Rgb) -> image::Rgba<u8> {
        let [r, g, b] = c.0;
        image::Rgba([r, g, b, 255])
    }

    const BG: image::Rgba<u8> = opaque(BACKGROUND);

    fn unit_cube() -> (Mesh, Vec<Vec3>) {
        let mesh = cube(Vec3::splat(-1.0), 2.0);
        let normals = mesh.vertex_normals();
        (mesh, normals)
    }

    fn slab(min: Vec3, max: Vec3) -> (Mesh, Vec<Vec3>) {
        let corner = |i: u32| {
            Vec3::new(
                if i & 1 == 0 { min.x } else { max.x },
                if i & 2 == 0 { min.y } else { max.y },
                if i & 4 == 0 { min.z } else { max.z },
            )
        };
        let mut mesh = Mesh::default();
        let mut normals = Vec::with_capacity(24);
        for (quad, n) in BOX_QUADS {
            let base = mesh.positions.len() as u32;
            mesh.positions.extend(quad.map(corner));
            normals.extend([n; 4]);
            mesh.triangles
                .extend(fan([base, base + 1, base + 2, base + 3]));
        }
        (mesh, normals)
    }

    fn framed(mesh: &Mesh) -> OrbitCamera {
        let mut cam = OrbitCamera::default();
        let (min, max) = mesh.bounds().unwrap();
        cam.fit_bounds(min, max);
        cam
    }

    fn facing_z(min: Vec3, max: Vec3) -> OrbitCamera {
        let mut cam = OrbitCamera::default();
        cam.preset(Axis::PosZ);
        cam.fit_bounds(min, max);
        cam
    }

    fn solid(key: LayerKey, color: Rgb) -> LayerDraw {
        LayerDraw {
            key,
            model: Mat4::IDENTITY,
            style: Style::Solid(color),
            opacity: 1.0,
        }
    }

    fn translucent(key: LayerKey, color: Rgb, opacity: f32) -> LayerDraw {
        LayerDraw {
            opacity,
            ..solid(key, color)
        }
    }

    fn linear_to_srgb(c: f32) -> f32 {
        if c <= 0.003_130_8 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    }

    fn linear_mix(parts: &[(Rgb, f32)]) -> [u8; 3] {
        let mut sum = [0.0f32; 3];
        for (color, weight) in parts {
            for (s, c) in sum.iter_mut().zip(linear_rgb(*color)) {
                *s += weight * c;
            }
        }
        sum.map(|c| (linear_to_srgb(c) * 255.0).round() as u8)
    }

    fn rgb_diff(p: image::Rgba<u8>, q: image::Rgba<u8>) -> u8 {
        (0..3).map(|i| p[i].abs_diff(q[i])).max().unwrap()
    }

    fn assert_rgb_near(p: image::Rgba<u8>, want: [u8; 3], tol: u8, what: &str) {
        let got = [p[0], p[1], p[2]];
        let off = (0..3).map(|i| got[i].abs_diff(want[i])).max().unwrap();
        assert!(off <= tol, "{what}: got {got:?}, want {want:?} ± {tol}");
    }

    #[test]
    fn cube_renders_in_the_center_and_background_elsewhere() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mesh, normals) = unit_cube();
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        let cam = framed(&mesh);
        let img = r
            .render_rgba_plain(
                &device,
                &queue,
                [64, 64],
                &cam,
                &[solid(LayerKey::Wt, WT_COLOR)],
            )
            .expect("a 64×64 frame");
        assert_eq!(img.dimensions(), (64, 64));
        let center = *img.get_pixel(32, 32);
        assert_ne!(center, BG, "the cube covers the centre");
        assert!(center[2] > center[0] && center[2] > 60, "{center:?}");
        for (x, y) in [(0, 0), (63, 0), (0, 63), (63, 63)] {
            assert_eq!(*img.get_pixel(x, y), BG, "corner ({x}, {y})");
        }
    }

    #[test]
    fn zero_size_and_empty_meshes_do_no_gpu_work() {
        let Some(rs) = headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let mut r = SceneRenderer::new(&rs);
        let (mesh, normals) = unit_cube();
        r.upload_with(&rs.device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        let cam = framed(&mesh);
        let layers = [
            translucent(LayerKey::Wt, WT_COLOR, 0.5),
            solid(LayerKey::Intersection, KO_COLOR),
        ];

        assert!(r
            .paint(&rs, [0, 100], &cam, &layers, DRAW, Background::Plain)
            .is_none());
        assert!(r
            .paint(&rs, [100, 0], &cam, &layers, DRAW, Background::Plain)
            .is_none());
        assert!(r
            .render_rgba(&rs, [0, 0], &cam, &layers, DRAW, Background::Plain)
            .is_none());
        assert!(!r.has_target(), "no texture for a zero-size view");
        assert!(r.texture_id().is_none());

        r.upload_with(
            &rs.device,
            LayerKey::Intersection,
            Geometry::of(&Mesh::default(), &[]),
        );
        assert!(!r.has_layer(LayerKey::Intersection));
        r.upload_with(
            &rs.device,
            LayerKey::Wt,
            Geometry::of(&Mesh::default(), &[]),
        );
        assert!(!r.has_layer(LayerKey::Wt));
        let img = r
            .render_rgba(&rs, [16, 16], &cam, &layers, DRAW, Background::Plain)
            .expect("an empty scene still renders its background");
        assert!(img.pixels().all(|p| *p == BG));

        assert!(r
            .paint(&rs, [32, 24], &cam, &layers, DRAW, Background::Plain)
            .is_some());
    }

    #[test]
    fn filling_a_slot_again_from_the_same_source_uploads_nothing() {
        let Some(rs) = headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let mut r = SceneRenderer::new(&rs);
        let (mesh, normals) = unit_cube();
        let n = mesh.positions.len();
        let counts = |r: &SceneRenderer| (r.version(), r.uploads());
        r.upload(
            &rs,
            LayerKey::Wt,
            Source::of(1),
            Geometry::of(&mesh, &normals),
        );
        r.set_scalars(&rs, LayerKey::Wt, Source::of("a"), || vec![1.0; n]);
        r.set_strands(&rs, Source::of(1), &[]);
        let filled = counts(&r);

        r.upload(
            &rs,
            LayerKey::Wt,
            Source::of(1),
            Geometry::of(&mesh, &normals),
        );
        r.set_scalars(&rs, LayerKey::Wt, Source::of("a"), || -> Vec<f32> {
            unreachable!("the scalars are not prepared again")
        });
        r.set_strands(&rs, Source::of(1), &[]);
        r.remove_lines();
        r.remove_lines();
        assert_eq!(counts(&r), filled, "nothing uploaded, same version");

        r.upload(
            &rs,
            LayerKey::Wt,
            Source::of(2),
            Geometry::of(&mesh, &normals),
        );
        assert_eq!(
            counts(&r),
            (filled.0 + 1, filled.1 + 1),
            "a new source uploads"
        );
        assert!(
            r.holds(Slot::Scalars(LayerKey::Wt), &Source::of("a")),
            "same vertex count"
        );

        let triangle = Mesh {
            positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y],
            triangles: vec![[0, 1, 2]],
        };
        r.upload(
            &rs,
            LayerKey::Wt,
            Source::of(3),
            Geometry::of(&triangle, &[]),
        );
        assert!(!r.holds(Slot::Scalars(LayerKey::Wt), &Source::of("a")));
        r.remove(LayerKey::Wt);
        assert!(!r.holds(Slot::Mesh(LayerKey::Wt), &Source::of(3)));
    }

    #[test]
    fn paint_registers_one_texture_id_across_resizes() {
        let Some(rs) = headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let mut r = SceneRenderer::new(&rs);
        let (mesh, normals) = unit_cube();
        r.upload_with(&rs.device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        let cam = framed(&mesh);
        let layers = [solid(LayerKey::Wt, WT_COLOR)];
        let first = r
            .paint(&rs, [40, 30], &cam, &layers, DRAW, Background::Plain)
            .expect("texture");
        let resized = r
            .paint(&rs, [80, 50], &cam, &layers, DRAW, Background::Plain)
            .expect("texture");
        assert_eq!(first, resized);
        assert!(rs.renderer.read().texture(&first).is_some());
    }

    #[test]
    fn exporting_leaves_the_on_screen_texture_alone() {
        let Some(rs) = headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let mut r = SceneRenderer::new(&rs);
        let (mesh, normals) = unit_cube();
        r.upload_with(&rs.device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        let cam = framed(&mesh);
        let layers = [solid(LayerKey::Wt, WT_COLOR)];
        let id = r
            .paint(&rs, [40, 30], &cam, &layers, DRAW, Background::Plain)
            .expect("texture");
        assert_eq!(r.target_size(), Some([40, 30]));

        let shot = r
            .render_rgba(&rs, [80, 60], &cam, &layers, DRAW, Background::Plain)
            .expect("a 2× screenshot");
        assert_eq!(shot.dimensions(), (80, 60));
        assert_eq!(
            r.target_size(),
            Some([40, 30]),
            "the view's target keeps its size"
        );
        assert!(rs.renderer.read().texture(&id).is_some());

        let again = r
            .paint(&rs, [40, 30], &cam, &layers, DRAW, Background::Plain)
            .expect("texture");
        assert_eq!(again, id);
        assert_eq!(r.target_size(), Some([40, 30]));
        assert!(rs.renderer.read().texture(&again).is_some());
        let view = r
            .render_rgba(&rs, [40, 30], &cam, &layers, DRAW, Background::Plain)
            .expect("a 1× frame");
        assert_ne!(*view.get_pixel(20, 15), BG, "the cube shows");
    }

    #[test]
    fn oit_targets_follow_resizes() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mesh, normals) = unit_cube();
        let cam = framed(&mesh);
        let layers = [translucent(LayerKey::Wt, WT_COLOR, 0.5)];
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        r.render_rgba_plain(&device, &queue, [80, 50], &cam, &layers)
            .expect("an 80×50 frame");
        let resized = r
            .render_rgba_plain(&device, &queue, [40, 30], &cam, &layers)
            .expect("a 40×30 frame");
        let mut fresh = SceneRenderer::with_device(&device, &queue);
        fresh.upload_with(&device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        let reference = fresh
            .render_rgba_plain(&device, &queue, [40, 30], &cam, &layers)
            .expect("a 40×30 frame");
        assert_eq!(resized, reference);
        assert_ne!(*resized.get_pixel(20, 15), BG, "the cube shows");
    }

    #[test]
    fn model_matrix_moves_a_layer_without_reupload() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mesh, normals) = unit_cube();
        r.upload_with(&device, LayerKey::Ko, Geometry::of(&mesh, &normals));
        let cam = framed(&mesh);
        let mut draw = solid(LayerKey::Ko, KO_COLOR);
        draw.model = Mat4::from_translation(Vec3::new(100.0, 0.0, 0.0));
        let img = r
            .render_rgba_plain(&device, &queue, [32, 32], &cam, &[draw])
            .unwrap();
        assert_eq!(*img.get_pixel(16, 16), BG, "the cube moved out of view");
        draw.model = Mat4::IDENTITY;
        let img = r
            .render_rgba_plain(&device, &queue, [32, 32], &cam, &[draw])
            .unwrap();
        let center = *img.get_pixel(16, 16);
        assert!(center[0] > center[2], "KO orange at the centre: {center:?}");
    }

    #[test]
    fn scalars_of_the_wrong_length_are_ignored() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mesh, normals) = unit_cube();
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        r.set_scalars_with(&queue, LayerKey::Wt, &[1.0; 8]);
        r.set_scalars_with(&queue, LayerKey::Wt, &[1.0; 3]);
        r.set_scalars_with(&queue, LayerKey::Union, &[1.0; 8]);
        r.remove(LayerKey::Wt);
        assert!(!r.has_layer(LayerKey::Wt));
        r.set_scalars_with(&queue, LayerKey::Wt, &[1.0; 8]);
        let cam = framed(&mesh);
        assert!(r
            .render_rgba_plain(
                &device,
                &queue,
                [8, 8],
                &cam,
                &[solid(LayerKey::Wt, WT_COLOR)]
            )
            .is_some());
    }

    #[test]
    fn translucent_layers_are_order_independent() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (a_mesh, a_normals) = slab(Vec3::new(-1.0, -1.0, 0.4), Vec3::new(0.3, 0.3, 0.5));
        let (b_mesh, b_normals) = slab(Vec3::new(-0.3, -0.3, -0.5), Vec3::new(1.0, 1.0, -0.4));
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&a_mesh, &a_normals));
        r.upload_with(&device, LayerKey::Ko, Geometry::of(&b_mesh, &b_normals));
        let cam = facing_z(Vec3::new(-1.0, -1.0, -0.5), Vec3::new(1.0, 1.0, 0.5));
        let a = translucent(LayerKey::Wt, WT_COLOR, 0.5);
        let b = translucent(LayerKey::Ko, KO_COLOR, 0.5);
        let mut render = |layers: &[LayerDraw]| {
            r.render_rgba_plain(&device, &queue, [64, 64], &cam, layers)
                .expect("a 64×64 frame")
        };
        let ab = render(&[a, b]);
        let ba = render(&[b, a]);
        let only_a = render(&[a]);
        let only_b = render(&[b]);

        let worst = ab
            .pixels()
            .zip(ba.pixels())
            .map(|(p, q)| rgb_diff(*p, *q))
            .max()
            .unwrap();
        eprintln!("max per-pixel RGB difference between draw orders: {worst}/255");
        assert!(worst <= 2, "draw order changed a pixel by {worst}/255");

        let overlap = *ab.get_pixel(32, 32);
        for (alone, name) in [(&only_a, "a"), (&only_b, "b")] {
            let d = rgb_diff(overlap, *alone.get_pixel(32, 32));
            assert!(
                d > 8,
                "overlap {overlap:?} ≈ {name} alone {:?}",
                alone.get_pixel(32, 32)
            );
        }
        for (x, y) in [(0, 0), (63, 0), (0, 63), (63, 63)] {
            assert_eq!(*ab.get_pixel(x, y), BG, "corner ({x}, {y})");
        }
    }

    #[test]
    fn translucent_layers_blend_in_linear_light_over_what_is_behind() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (front, front_normals) = slab(Vec3::new(-1.0, -1.0, 0.4), Vec3::new(1.0, 1.0, 0.5));
        let (back, back_normals) = slab(Vec3::new(-1.0, -1.0, -0.5), Vec3::new(1.0, 1.0, -0.4));
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&front, &front_normals));
        r.upload_with(&device, LayerKey::Ko, Geometry::of(&back, &back_normals));
        let cam = facing_z(Vec3::new(-1.0, -1.0, -0.5), Vec3::new(1.0, 1.0, 0.5));
        let mut centre = |layers: &[LayerDraw]| {
            *r.render_rgba_plain(&device, &queue, [64, 64], &cam, layers)
                .expect("a 64×64 frame")
                .get_pixel(32, 32)
        };

        let alpha = 0.5;
        let through_both_faces = (1.0 - alpha) * (1.0 - alpha);
        let over_bg = centre(&[translucent(LayerKey::Wt, WT_COLOR, alpha)]);
        assert_rgb_near(
            over_bg,
            linear_mix(&[
                (WT_COLOR, 1.0 - through_both_faces),
                (BACKGROUND, through_both_faces),
            ]),
            2,
            "WT at 0.5 over the background",
        );
        let over_opaque = centre(&[
            translucent(LayerKey::Wt, WT_COLOR, alpha),
            solid(LayerKey::Ko, KO_COLOR),
        ]);
        assert_rgb_near(
            over_opaque,
            linear_mix(&[
                (WT_COLOR, 1.0 - through_both_faces),
                (KO_COLOR, through_both_faces),
            ]),
            2,
            "WT at 0.5 over opaque KO",
        );
    }

    #[test]
    fn opaque_depth_hides_translucent_layers_behind_it() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (front, front_normals) = slab(Vec3::new(-1.0, -1.0, 0.4), Vec3::new(1.0, 1.0, 0.5));
        let (back, back_normals) = slab(Vec3::new(-1.0, -1.0, -0.5), Vec3::new(1.0, 1.0, -0.4));
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&front, &front_normals));
        r.upload_with(&device, LayerKey::Ko, Geometry::of(&back, &back_normals));
        let cam = facing_z(Vec3::new(-1.0, -1.0, -0.5), Vec3::new(1.0, 1.0, 0.5));
        let mut render = |layers: &[LayerDraw]| {
            r.render_rgba_plain(&device, &queue, [32, 32], &cam, layers)
                .expect("a 32×32 frame")
        };
        let alone = render(&[solid(LayerKey::Wt, WT_COLOR)]);
        let with_hidden = render(&[
            translucent(LayerKey::Ko, KO_COLOR, 0.5),
            solid(LayerKey::Wt, WT_COLOR),
        ]);
        assert_eq!(
            alone.get_pixel(16, 16),
            with_hidden.get_pixel(16, 16),
            "translucent KO behind opaque WT must not show"
        );
    }

    #[test]
    fn coincident_translucent_surfaces_blend_without_speckle() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (min, max) = (Vec3::new(-1.0, -1.0, -0.05), Vec3::new(1.0, 1.0, 0.05));
        let (mesh, normals) = slab(min, max);
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        r.upload_with(&device, LayerKey::Ko, Geometry::of(&mesh, &normals));
        let cam = facing_z(min, max);
        let near_identity =
            Mat4::from_rotation_y(2e-7) * Mat4::from_translation(Vec3::new(0.0, 0.0, 1e-7));
        let pair = |opacity: f32| {
            let wt = translucent(LayerKey::Wt, WT_COLOR, opacity);
            let ko = LayerDraw {
                model: near_identity,
                ..translucent(LayerKey::Ko, KO_COLOR, opacity)
            };
            [wt, ko]
        };
        let stats = |img: &image::RgbaImage| {
            let px: Vec<[f64; 3]> = (16..48)
                .flat_map(|y| (16..48).map(move |x| (x, y)))
                .map(|(x, y)| {
                    let p = img.get_pixel(x, y);
                    [p[0], p[1], p[2]].map(f64::from)
                })
                .collect();
            let n = px.len() as f64;
            let mean: [f64; 3] = std::array::from_fn(|c| px.iter().map(|p| p[c]).sum::<f64>() / n);
            let sd: [f64; 3] = std::array::from_fn(|c| {
                (px.iter().map(|p| (p[c] - mean[c]).powi(2)).sum::<f64>() / n).sqrt()
            });
            let worst: [f64; 3] = std::array::from_fn(|c| {
                px.iter()
                    .map(|p| (p[c] - mean[c]).abs())
                    .fold(0.0, f64::max)
            });
            (mean, sd, worst)
        };

        let alpha = 0.5;
        let img = r
            .render_rgba_plain(&device, &queue, [64, 64], &cam, &pair(alpha))
            .expect("a 64×64 frame");
        let (mean, sd, worst) = stats(&img);
        eprintln!(
            "coincident at 0.5: mean {mean:.1?}, sd {sd:.2?}, max deviation {worst:.1?} (1/255)"
        );

        assert!(sd.iter().all(|&s| s <= 2.0), "speckled: sd {sd:?}");
        assert!(
            worst.iter().all(|&w| w <= 5.0),
            "speckled: max deviation {worst:?}"
        );
        let through_four_faces = (1.0 - alpha).powi(4);
        let each = 0.5 * (1.0 - through_four_faces);
        assert_rgb_near(
            *img.get_pixel(32, 32),
            linear_mix(&[
                (WT_COLOR, each),
                (KO_COLOR, each),
                (BACKGROUND, through_four_faces),
            ]),
            2,
            "WT and KO coincident at 0.5",
        );
    }
    fn scalar_draw(
        key: LayerKey,
        map: MapKind,
        min: f32,
        max: f32,
        contour: Option<f32>,
    ) -> LayerDraw {
        LayerDraw {
            key,
            model: Mat4::IDENTITY,
            style: Style::Scalar {
                map,
                min,
                max,
                contour,
            },
            opacity: 1.0,
        }
    }

    fn render_scalar_slab(
        scalars: impl Fn(&Mesh) -> Vec<f32>,
        draw: LayerDraw,
    ) -> Option<image::RgbaImage> {
        let (mut r, device, queue) = SceneRenderer::headless()?;
        let (min, max) = (Vec3::new(-1.0, -1.0, -0.05), Vec3::new(1.0, 1.0, 0.05));
        let (mesh, normals) = slab(min, max);
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        r.set_scalars_with(&queue, LayerKey::Wt, &scalars(&mesh));
        let cam = facing_z(min, max);
        r.render_rgba_plain(&device, &queue, [64, 64], &cam, &[draw])
    }

    #[test]
    fn a_replaced_layer_keeps_its_scalars_while_the_vertex_count_holds() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (min, max) = (Vec3::new(-1.0, -1.0, -0.05), Vec3::new(1.0, 1.0, 0.05));
        let (mesh, normals) = slab(min, max);
        let cam = facing_z(min, max);
        let draw = [scalar_draw(
            LayerKey::Wt,
            MapKind::Sequential,
            0.0,
            1.0,
            None,
        )];
        let centre = |r: &mut SceneRenderer| {
            let img = r.render_rgba_plain(&device, &queue, [16, 16], &cam, &draw);
            *img.expect("a 16×16 frame").get_pixel(8, 8)
        };
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        let zero = centre(&mut r);
        r.set_scalars_with(&queue, LayerKey::Wt, &vec![1.0; mesh.positions.len()]);
        let one = centre(&mut r);
        assert_ne!(one, zero);

        let moved: Vec<Vec3> = mesh.positions.iter().map(|p| *p * 1.01).collect();
        let same_count = Geometry {
            positions: &moved,
            ..Geometry::of(&mesh, &normals)
        };
        r.upload_with(&device, LayerKey::Wt, same_count);
        assert_eq!(centre(&mut r), one, "same vertex count");

        let mut grown = mesh.clone();
        grown.positions.push(Vec3::ZERO);
        let grown_normals: Vec<Vec3> = normals.iter().copied().chain([Vec3::Z]).collect();
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&grown, &grown_normals));
        assert_eq!(centre(&mut r), zero, "another vertex count");
    }

    #[test]
    fn nan_scalars_render_gray() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mesh, normals) = unit_cube();
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        r.set_scalars_with(&queue, LayerKey::Wt, &[f32::NAN; 8]);
        let cam = framed(&mesh);
        for map in [MapKind::Sequential, MapKind::Diverging] {
            for contour in [None, Some(0.5)] {
                let img = r
                    .render_rgba_plain(
                        &device,
                        &queue,
                        [64, 64],
                        &cam,
                        &[scalar_draw(LayerKey::Wt, map, -1.0, 1.0, contour)],
                    )
                    .expect("a 64×64 frame");
                let c = *img.get_pixel(32, 32);
                assert_ne!(c, BG, "the cube covers the centre");
                assert!(
                    c[0].abs_diff(c[1]) <= 2 && c[1].abs_diff(c[2]) <= 2,
                    "{map:?} {contour:?}: NaN must be gray, got {c:?}"
                );
                assert!(c[0] > 40, "lit gray, not black: {c:?}");
                let want = r
                    .render_rgba_plain(
                        &device,
                        &queue,
                        [64, 64],
                        &cam,
                        &[solid(LayerKey::Wt, Rgb([0x80, 0x80, 0x80]))],
                    )
                    .expect("a 64×64 frame");
                assert!(
                    rgb_diff(c, *want.get_pixel(32, 32)) <= 2,
                    "{map:?} {contour:?}: {c:?} vs {:?}",
                    want.get_pixel(32, 32)
                );
            }
        }
    }

    #[test]
    fn scalars_map_through_the_lut_at_the_range_ends_and_middle() {
        use crate::app::colormap::{lut_diverging, lut_sequential};
        use crate::app::palette::{DivergingScale, SequentialScale};
        let cases = [
            (MapKind::Sequential, 0.0, 0.0, 10.0, 0usize),
            (MapKind::Sequential, 10.0, 0.0, 10.0, 255),
            (MapKind::Sequential, 99.0, 0.0, 10.0, 255),
            (MapKind::Sequential, -9.0, 0.0, 10.0, 0),
            (MapKind::Diverging, -2.0, -2.0, 2.0, 0),
            (MapKind::Diverging, 2.0, -2.0, 2.0, 255),
            (MapKind::Diverging, 0.0, -2.0, 2.0, 128),
        ];
        for (map, value, min, max, index) in cases {
            let Some(img) = render_scalar_slab(
                |m| vec![value; m.positions.len()],
                scalar_draw(LayerKey::Wt, map, min, max, None),
            ) else {
                eprintln!("skipped: no GPU");
                return;
            };
            let want = match map {
                MapKind::Sequential => lut_sequential(SequentialScale::Viridis),
                MapKind::Diverging => lut_diverging(DivergingScale::RedBlue),
            }[index];
            assert_rgb_near(
                *img.get_pixel(32, 32),
                [want[0], want[1], want[2]],
                4,
                &format!("{map:?} {value} in [{min}, {max}]"),
            );
        }
    }

    #[test]
    fn contours_darken_the_level_lines_only() {
        let scalars = |m: &Mesh| m.positions.iter().map(|p| p.x).collect::<Vec<_>>();
        let draw = |contour| scalar_draw(LayerKey::Wt, MapKind::Sequential, -1.0, 1.0, contour);
        let Some(plain) = render_scalar_slab(scalars, draw(None)) else {
            eprintln!("skipped: no GPU");
            return;
        };
        let lined = render_scalar_slab(scalars, draw(Some(0.5))).unwrap();
        let (mut same, mut darker, mut brighter) = (0, 0, 0);
        for y in 24..40 {
            for x in 16..48 {
                let (p, q) = (plain.get_pixel(x, y), lined.get_pixel(x, y));
                let (sp, sq) = (
                    u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]),
                    u32::from(q[0]) + u32::from(q[1]) + u32::from(q[2]),
                );
                match sq.cmp(&sp) {
                    std::cmp::Ordering::Equal => same += 1,
                    std::cmp::Ordering::Less => darker += 1,
                    std::cmp::Ordering::Greater => brighter += 1,
                }
            }
        }
        eprintln!("contours: {same} unchanged, {darker} darker, {brighter} brighter");
        assert!(darker >= 20, "lines are drawn: {darker}");
        assert!(
            same >= 100,
            "the surface between lines is untouched: {same}"
        );
        assert_eq!(brighter, 0);
        let off = render_scalar_slab(scalars, draw(None)).unwrap();
        assert_eq!(off, plain);
    }

    const DRAW: StrandDraw = StrandDraw {
        width_px: 2.0,
        on_top: false,
        show_strands: true,
        show_crosses: true,
    };

    fn style(strands: StrandDraw, background: Background) -> FrameStyle {
        FrameStyle {
            strands,
            background,
            scale: 1.0,
        }
    }

    impl SceneRenderer {
        fn render_rgba_plain(
            &mut self,
            device: &wgpu::Device,
            queue: &wgpu::Queue,
            size_px: [u32; 2],
            cam: &OrbitCamera,
            layers: &[LayerDraw],
        ) -> Option<image::RgbaImage> {
            let style = style(DRAW, Background::Plain);
            self.render_rgba_with(device, queue, size_px, cam, layers, style)
        }
    }

    fn pixels_near(img: &image::RgbaImage, want: [u8; 3]) -> Vec<(u32, u32)> {
        img.enumerate_pixels()
            .filter(|(_, _, p)| (0..3).all(|i| p[i].abs_diff(want[i]) <= 1))
            .map(|(x, y, _)| (x, y))
            .collect()
    }

    fn strand(points: &[Vec3], colour: Animal) -> Strand {
        Strand {
            points: points.to_vec(),
            colour,
            curved: points.len() > 2,
        }
    }

    fn straight(from: Vec3, to: Vec3, colour: Animal) -> Strand {
        strand(&[from, to], colour)
    }

    fn flat_cam() -> OrbitCamera {
        facing_z(Vec3::new(-1.0, -1.0, -0.05), Vec3::new(1.0, 1.0, 0.05))
    }

    fn pixel_of(cam: &OrbitCamera, size: [u32; 2], p: Vec3) -> (f32, f32) {
        let clip = cam.proj(size[0] as f32 / size[1] as f32) * cam.view() * p.extend(1.0);
        let ndc = clip.truncate() / clip.w;
        (
            (ndc.x + 1.0) * 0.5 * size[0] as f32,
            (1.0 - ndc.y) * 0.5 * size[1] as f32,
        )
    }

    fn colored_near(img: &image::RgbaImage, at: (f32, f32), want: [u8; 3]) -> bool {
        let (cx, cy) = (at.0.floor() as i64, at.1.floor() as i64);
        (-1..=1).any(|dy| {
            (-1..=1).any(|dx| {
                let (x, y) = (cx + dx, cy + dy);
                x >= 0
                    && y >= 0
                    && (x as u32) < img.width()
                    && (y as u32) < img.height()
                    && (0..3).all(|i| img.get_pixel(x as u32, y as u32)[i].abs_diff(want[i]) <= 1)
            })
        })
    }

    fn rows_at(img: &image::RgbaImage, x: u32, want: [u8; 3]) -> Vec<u32> {
        (0..img.height())
            .filter(|&y| (0..3).all(|i| img.get_pixel(x, y)[i].abs_diff(want[i]) <= 1))
            .collect()
    }

    #[test]
    fn strand_lines_draw_and_empty_strands_are_skipped() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let cam = flat_cam();
        let across = straight(
            Vec3::new(-0.9, 0.0, 0.0),
            Vec3::new(0.9, 0.0, 0.0),
            Animal::Ko,
        );
        r.set_strands_with(&device, &[across]);
        assert_eq!(r.segment_count(), 1);
        let img = r
            .render_rgba_plain(&device, &queue, [64, 64], &cam, &[])
            .expect("a 64×64 frame");
        let hits = pixels_near(&img, KO_COLOR.0);
        assert!(hits.len() >= 40, "a line of KO pixels: {}", hits.len());
        let xs = hits.iter().map(|h| h.0);
        let ys: Vec<u32> = hits.iter().map(|h| h.1).collect();
        assert!(xs.clone().min().unwrap() < 16 && xs.max().unwrap() > 48);
        assert!(
            ys.iter().max().unwrap() - ys.iter().min().unwrap() <= 2,
            "{ys:?}"
        );

        let wt = straight(
            Vec3::new(-0.9, 0.0, 0.0),
            Vec3::new(0.9, 0.0, 0.0),
            Animal::Wt,
        );
        r.set_strands_with(&device, &[wt]);
        let img = r
            .render_rgba_plain(&device, &queue, [64, 64], &cam, &[])
            .unwrap();
        assert!(pixels_near(&img, WT_COLOR.0).len() >= 40);
        assert!(pixels_near(&img, KO_COLOR.0).is_empty());

        for strands in [
            Vec::new(),
            vec![strand(&[], Animal::Ko), strand(&[Vec3::ZERO], Animal::Wt)],
        ] {
            r.set_strands_with(&device, &strands);
            assert_eq!(r.segment_count(), 0);
            assert!(r.strands.is_none(), "no buffer");
            let img = r
                .render_rgba_plain(&device, &queue, [64, 64], &cam, &[])
                .expect("no strands still renders");
            assert!(img.pixels().all(|p| *p == BG));
        }
    }

    #[test]
    fn strands_are_two_pixels_wide() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let cam = flat_cam();
        let across = straight(
            Vec3::new(-0.9, 0.1, 0.0),
            Vec3::new(0.9, 0.1, 0.0),
            Animal::Ko,
        );
        r.set_strands_with(&device, &[across]);
        let img = r
            .render_rgba_plain(&device, &queue, [64, 64], &cam, &[])
            .unwrap();
        for x in [20, 32, 44] {
            let rows = rows_at(&img, x, KO_COLOR.0);
            eprintln!("column {x}: rows {rows:?}");
            assert!(
                (2..=3).contains(&rows.len()),
                "2 px wide (± 1) at column {x}: {rows:?}"
            );
            assert!(rows.windows(2).all(|w| w[1] == w[0] + 1), "{rows:?}");
        }
    }

    #[test]
    fn zero_or_invalid_width_draws_no_strands() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let cam = flat_cam();
        let across = straight(
            Vec3::new(-0.9, 0.0, 0.0),
            Vec3::new(0.9, 0.0, 0.0),
            Animal::Ko,
        );
        r.set_strands_with(&device, &[across]);
        for width_px in [0.0, -2.0, f32::NAN, f32::INFINITY] {
            for on_top in [false, true] {
                let draw = StrandDraw {
                    width_px,
                    on_top,
                    show_strands: true,
                    show_crosses: true,
                };
                let img = r
                    .render_rgba_with(
                        &device,
                        &queue,
                        [64, 64],
                        &cam,
                        &[],
                        style(draw, Background::Plain),
                    )
                    .expect("a frame");
                assert!(img.pixels().all(|p| *p == BG), "{draw:?} draws nothing");
            }
        }
    }

    #[test]
    fn polylines_draw_every_segment() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let cam = flat_cam();
        let size = [64, 64];
        let corner = [
            Vec3::new(-0.6, 0.6, 0.0),
            Vec3::new(-0.6, -0.6, 0.0),
            Vec3::new(0.6, -0.6, 0.0),
        ];
        r.set_strands_with(&device, &[strand(&corner, Animal::Ko)]);
        assert_eq!(r.segment_count(), 2);
        let img = r
            .render_rgba_plain(&device, &queue, size, &cam, &[])
            .unwrap();
        let ko = KO_COLOR.0;
        for (a, b, leg) in [(0, 1, "left leg"), (1, 2, "bottom leg")] {
            for t in [0.25, 0.5, 0.75] {
                let p = corner[a].lerp(corner[b], t);
                assert!(
                    colored_near(&img, pixel_of(&cam, size, p), ko),
                    "{leg} at {t}"
                );
            }
        }
        let chord = corner[0].lerp(corner[2], 0.5);
        assert!(!colored_near(&img, pixel_of(&cam, size, chord), ko));
    }

    #[test]
    fn strands_are_depth_tested_against_opaque_layers() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (min, max) = (Vec3::new(-1.0, -1.0, 0.4), Vec3::new(1.0, 1.0, 0.5));
        let (mesh, normals) = slab(min, max);
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        let cam = facing_z(min, max);
        let layers = [solid(LayerKey::Wt, WT_COLOR)];
        let line_at =
            |z: f32| straight(Vec3::new(-0.5, 0.0, z), Vec3::new(0.5, 0.0, z), Animal::Ko);
        let mut shows = |z: f32| {
            r.set_strands_with(&device, &[line_at(z)]);
            let img = r
                .render_rgba_plain(&device, &queue, [64, 64], &cam, &layers)
                .unwrap();
            !pixels_near(&img, KO_COLOR.0).is_empty()
        };
        assert!(!shows(0.0), "behind the opaque slab");
        assert!(shows(0.9), "in front of the opaque slab");
    }

    #[test]
    fn on_top_strands_show_through_opaque_surfaces() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (min, max) = (Vec3::new(-1.0, -1.0, 0.4), Vec3::new(1.0, 1.0, 0.5));
        let (mesh, normals) = slab(min, max);
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        let cam = facing_z(min, max);
        let behind = straight(
            Vec3::new(-0.5, 0.0, 0.0),
            Vec3::new(0.5, 0.0, 0.0),
            Animal::Ko,
        );
        r.set_strands_with(&device, &[behind]);
        let mut ko_pixels = |layers: &[LayerDraw], on_top: bool| {
            let draw = StrandDraw {
                width_px: 2.0,
                on_top,
                show_strands: true,
                show_crosses: true,
            };
            let img = r
                .render_rgba_with(
                    &device,
                    &queue,
                    [64, 64],
                    &cam,
                    layers,
                    style(draw, Background::Plain),
                )
                .unwrap();
            pixels_near(&img, KO_COLOR.0).len()
        };
        let opaque = [solid(LayerKey::Wt, WT_COLOR)];
        assert_eq!(ko_pixels(&opaque, false), 0, "hidden when depth-tested");
        let shown = ko_pixels(&opaque, true);
        assert!(shown >= 40, "on top of the opaque slab: {shown}");
        let see_through = [translucent(LayerKey::Wt, WT_COLOR, 0.5)];
        assert_eq!(ko_pixels(&see_through, false), 0, "tinted when under it");
        assert_eq!(ko_pixels(&see_through, true), shown, "untinted on top");
    }

    #[test]
    fn checker_background_alternates() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let cam = flat_cam();
        let mut render = |layers: &[LayerDraw], background| {
            r.render_rgba_with(
                &device,
                &queue,
                [64, 64],
                &cam,
                layers,
                style(DRAW, background),
            )
            .unwrap()
        };
        let checker = render(
            &[],
            Background::Checker {
                square_px: CHECKER_POINTS,
                origin_px: [0.0; 2],
            },
        );
        let light = opaque(CHECKER_LIGHT);
        assert_ne!(checker.get_pixel(2, 2), checker.get_pixel(18, 2));
        for (x, y, want) in [
            (2, 2, BG),
            (15, 15, BG),
            (16, 0, light),
            (18, 2, light),
            (2, 18, light),
            (18, 18, BG),
            (40, 2, BG),
            (63, 63, BG),
        ] {
            assert_eq!(*checker.get_pixel(x, y), want, "({x}, {y})");
        }
        let shifted = render(
            &[],
            Background::Checker {
                square_px: CHECKER_POINTS,
                origin_px: [8.0, 4.0],
            },
        );
        for (x, y) in [(2, 2), (18, 2), (2, 18), (40, 50), (55, 59)] {
            assert_eq!(
                shifted.get_pixel(x + 8, y + 4),
                checker.get_pixel(x, y),
                "the pattern starts at the origin ({x}, {y})"
            );
        }
        assert_eq!(
            *shifted.get_pixel(2, 10),
            light,
            "a square before the origin"
        );
        let plain = render(&[], Background::Plain);
        assert!(plain.pixels().all(|p| *p == BG), "uniform #1E1E1E");

        let (mesh, normals) = slab(Vec3::new(-1.0, -1.0, -0.05), Vec3::new(1.0, 1.0, 0.05));
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        let mut render = |layers: &[LayerDraw], background| {
            r.render_rgba_with(
                &device,
                &queue,
                [64, 64],
                &cam,
                layers,
                style(DRAW, background),
            )
            .unwrap()
        };
        let over_plain = render(&[solid(LayerKey::Wt, WT_COLOR)], Background::Plain);
        let over_checker = render(
            &[solid(LayerKey::Wt, WT_COLOR)],
            Background::Checker {
                square_px: CHECKER_POINTS,
                origin_px: [0.0; 2],
            },
        );
        assert_eq!(over_plain.get_pixel(32, 32), over_checker.get_pixel(32, 32));
        let glass = [translucent(LayerKey::Wt, WT_COLOR, 0.5)];
        let glass_checker = render(
            &glass,
            Background::Checker {
                square_px: CHECKER_POINTS,
                origin_px: [0.0; 2],
            },
        );
        let glass_plain = render(&glass, Background::Plain);
        assert_eq!(
            glass_checker.get_pixel(32, 32),
            glass_plain.get_pixel(32, 32)
        );
        assert!(
            rgb_diff(
                *glass_checker.get_pixel(24, 40),
                *glass_plain.get_pixel(24, 40)
            ) > 0
        );
    }

    #[test]
    fn strands_through_the_near_plane_draw_their_visible_part() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let cam = flat_cam();
        let size = [64, 64];
        let start = Vec3::new(0.5, 0.0, 0.0);
        let behind = start + 2.0 * cam.eye();
        r.set_strands_with(&device, &[straight(start, behind, Animal::Ko)]);
        let img = r
            .render_rgba_plain(&device, &queue, size, &cam, &[])
            .unwrap();
        let ko = KO_COLOR.0;
        let (sx, sy) = pixel_of(&cam, size, start);
        assert!(colored_near(&img, (sx, sy), ko), "the near end");
        let nearer = pixel_of(&cam, size, start + 1.5 * Vec3::Z);
        assert!(nearer.0 > sx + 3.0, "{nearer:?} lies right of {sx}");
        assert!(
            colored_near(&img, nearer, ko),
            "nearer the eye, still in view"
        );
        let hits = pixels_near(&img, ko);
        assert!(
            hits.iter().all(|&(x, _)| x as f32 >= sx - 2.0),
            "nothing left of the start: {hits:?}"
        );
    }

    #[test]
    fn screenshots_double_the_strand_width_and_the_checker() {
        let Some(rs) = headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let mut r = SceneRenderer::new(&rs);
        let cam = flat_cam();
        let across = straight(
            Vec3::new(-0.9, 0.1, 0.0),
            Vec3::new(0.9, 0.1, 0.0),
            Animal::Ko,
        );
        r.set_strands_with(&rs.device, &[across]);
        let shot = r
            .render_rgba(
                &rs,
                [128, 128],
                &cam,
                &[],
                DRAW,
                Background::Checker {
                    square_px: CHECKER_POINTS,
                    origin_px: [0.0; 2],
                },
            )
            .expect("a 2× screenshot");
        for x in [40, 64, 88] {
            let rows = rows_at(&shot, x, KO_COLOR.0);
            assert!(
                (4..=5).contains(&rows.len()),
                "4 px wide (± 1) at column {x}: {rows:?}"
            );
        }
        let light = opaque(CHECKER_LIGHT);
        for (x, y, want) in [(2, 2, BG), (18, 2, BG), (31, 31, BG), (34, 2, light)] {
            assert_eq!(*shot.get_pixel(x, y), want, "32-px squares at ({x}, {y})");
        }
    }

    #[test]
    fn checker_squares_follow_the_requested_size() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let cam = flat_cam();
        let light = opaque(CHECKER_LIGHT);
        let pixels_per_point = 1.5;
        let square_px = CHECKER_POINTS * pixels_per_point;
        let shot = r
            .render_rgba_with(
                &device,
                &queue,
                [64, 64],
                &cam,
                &[],
                style(
                    DRAW,
                    Background::Checker {
                        square_px,
                        origin_px: [0.0; 2],
                    },
                ),
            )
            .unwrap();
        for (x, y, want) in [
            (2, 2, BG),
            (23, 23, BG),
            (25, 2, light),
            (2, 25, light),
            (25, 25, BG),
            (50, 2, BG),
        ] {
            assert_eq!(*shot.get_pixel(x, y), want, "24-px squares at ({x}, {y})");
        }
    }

    fn owner_slab(
        r: &mut SceneRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        owner: impl Fn(Vec3) -> f32,
    ) {
        let (mesh, normals) = slab(Vec3::new(-1.0, -1.0, -0.05), Vec3::new(1.0, 1.0, 0.05));
        r.upload_with(device, LayerKey::Union, Geometry::of(&mesh, &normals));
        let owners: Vec<f32> = mesh.positions.iter().map(|&p| owner(p)).collect();
        r.set_scalars_with(queue, LayerKey::Union, &owners);
    }

    fn owner_draw(opacity: f32) -> LayerDraw {
        LayerDraw {
            key: LayerKey::Union,
            model: Mat4::IDENTITY,
            style: Style::Owner { outline: false },
            opacity,
        }
    }

    #[test]
    fn owner_style_tints_by_the_rounded_scalar_in_both_passes() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let cam = flat_cam();
        for (owner, color, name) in [
            (0.0, SHARED_COLOR, "shared"),
            (1.0, WT_COLOR, "WT"),
            (2.0, KO_COLOR, "KO"),
        ] {
            owner_slab(&mut r, &device, &queue, |_| owner);
            for opacity in [1.0, 0.5] {
                let got = *r
                    .render_rgba_plain(&device, &queue, [64, 64], &cam, &[owner_draw(opacity)])
                    .unwrap()
                    .get_pixel(32, 32);
                let want = *r
                    .render_rgba_plain(
                        &device,
                        &queue,
                        [64, 64],
                        &cam,
                        &[translucent(LayerKey::Union, color, opacity)],
                    )
                    .unwrap()
                    .get_pixel(32, 32);
                assert!(
                    rgb_diff(got, want) <= 2,
                    "{name} at opacity {opacity}: owner {got:?}, solid {want:?}"
                );
                assert_ne!(got, BG);
            }
        }
    }

    #[test]
    fn owner_boundaries_do_not_pass_through_the_other_owner_colour() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        owner_slab(
            &mut r,
            &device,
            &queue,
            |p| if p.x < 0.0 { 0.0 } else { 2.0 },
        );
        let img = r
            .render_rgba_plain(&device, &queue, [64, 64], &flat_cam(), &[owner_draw(1.0)])
            .unwrap();
        let blue = |p: &image::Rgba<u8>| p[2] > p[0].saturating_add(20);
        let row: Vec<_> = (0..64)
            .map(|x| *img.get_pixel(x, 32))
            .filter(|p| *p != BG)
            .collect();
        assert!(row.len() > 20, "the slab spans the row");
        assert!(!row.iter().any(blue), "no WT-coloured pixel: {row:?}");
        assert!(
            row.first().unwrap()[0].abs_diff(row.first().unwrap()[2]) <= 2,
            "gray left"
        );
        assert!(
            row.last().unwrap()[0] > row.last().unwrap()[2] + 40,
            "orange right"
        );
    }

    #[test]
    fn palette_changes_layer_and_strand_colours() {
        use crate::app::palette::Preset;
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (min, max) = (Vec3::new(-1.0, -1.0, 0.4), Vec3::new(1.0, 1.0, 0.5));
        let (mesh, normals) = slab(min, max);
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        let cam = facing_z(min, max);
        let line =
            |y: f32, colour| straight(Vec3::new(-0.9, y, 0.9), Vec3::new(0.9, y, 0.9), colour);
        r.set_strands_with(&device, &[line(0.5, Animal::Ko), line(-0.5, Animal::Wt)]);
        let layers = [LayerDraw {
            key: LayerKey::Wt,
            model: Mat4::IDENTITY,
            style: Style::Swatch(Swatch::Overlap),
            opacity: 1.0,
        }];
        let uploads = r.uploads();
        let frame = |r: &mut SceneRenderer| {
            r.render_rgba_plain(&device, &queue, [64, 64], &cam, &layers)
                .expect("a 64×64 frame")
        };

        let default = Preset::Default.palette();
        let img = frame(&mut r);
        assert_rgb_near(
            *img.get_pixel(32, 32),
            default.overlap.0,
            2,
            "default overlap",
        );
        assert_eq!(default.wt.0, WT_COLOR.0, "the constants are the defaults");
        assert!(pixels_near(&img, default.ko.0).len() >= 40, "KO strand");
        assert!(pixels_near(&img, default.wt.0).len() >= 40, "WT strand");

        let fig6 = Preset::Figure6.palette();
        r.set_palette(&fig6);
        let img = frame(&mut r);
        assert_rgb_near(
            *img.get_pixel(32, 32),
            [0x80, 0x80, 0x80],
            2,
            "Figure 6 overlap",
        );
        let line_px = pixels_near(&img, [0xC8, 0xD8, 0x50]).len();
        assert!(line_px >= 80, "both strands in #C8D850: {line_px}");
        assert!(pixels_near(&img, fig6.ko.0).is_empty());
        assert!(pixels_near(&img, default.ko.0).is_empty());

        let safe = Preset::ColourBlindSafe.palette();
        r.set_palette(&safe);
        let img = frame(&mut r);
        assert!(pixels_near(&img, safe.ko.0).len() >= 40, "#D55E00 strand");
        assert!(pixels_near(&img, safe.wt.0).len() >= 40, "#0072B2 strand");
        assert!(pixels_near(&img, [0xC8, 0xD8, 0x50]).is_empty());

        owner_slab(&mut r, &device, &queue, |_| 2.0);
        let uploads_with_union = r.uploads();
        r.set_palette(&fig6);
        let tint = |r: &mut SceneRenderer| {
            *r.render_rgba_plain(&device, &queue, [64, 64], &flat_cam(), &[owner_draw(1.0)])
                .unwrap()
                .get_pixel(32, 32)
        };
        assert_rgb_near(
            tint(&mut r),
            [0x2F, 0xA8, 0x2F],
            2,
            "Figure 6 KO owner tint",
        );
        r.set_palette(&default);
        assert_rgb_near(tint(&mut r), default.ko.0, 2, "default KO owner tint");

        assert_eq!(uploads_with_union, uploads + 1, "the union's upload only");
        assert_eq!(
            r.uploads(),
            uploads_with_union,
            "no upload from set_palette"
        );
    }

    #[test]
    fn owner_outline_darkens_only_boundaries() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let cam = flat_cam();
        owner_slab(
            &mut r,
            &device,
            &queue,
            |p| if p.x < 0.0 { 0.0 } else { 2.0 },
        );
        let draw = |outline: bool, opacity: f32| LayerDraw {
            style: Style::Owner { outline },
            ..owner_draw(opacity)
        };
        let render = |r: &mut SceneRenderer, d: LayerDraw| {
            r.render_rgba_plain(&device, &queue, [64, 64], &cam, &[d])
                .expect("a 64×64 frame")
        };
        let luma = |p: &image::Rgba<u8>| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]);
        let dark_columns = |plain: &image::RgbaImage, lined: &image::RgbaImage, y: u32| {
            (0..64)
                .filter(|&x| *plain.get_pixel(x, y) != BG)
                .filter(|&x| luma(lined.get_pixel(x, y)) + 60 < luma(plain.get_pixel(x, y)))
                .collect::<Vec<u32>>()
        };

        let plain = render(&mut r, draw(false, 1.0));
        let lined = render(&mut r, draw(true, 1.0));
        let inside = (0..64).filter(|&x| *plain.get_pixel(x, 32) != BG).count();
        assert!(inside > 20, "the slab spans the row: {inside}");
        let mut narrow = 0;
        for y in [16, 32, 48] {
            let cols = dark_columns(&plain, &lined, y);
            eprintln!("outline at 1 px/pt, row {y}: columns {cols:?}");
            assert!((1..=3).contains(&cols.len()), "about 1.5 px wide: {cols:?}");
            assert!(
                cols.iter().all(|&x| x.abs_diff(32) <= 2),
                "at x = 0: {cols:?}"
            );
            assert!(cols.windows(2).all(|w| w[1] == w[0] + 1), "{cols:?}");
            narrow = narrow.max(cols.len());
        }
        for (x, y, p) in lined.enumerate_pixels() {
            if x.abs_diff(32) > 3 {
                assert_eq!(p, plain.get_pixel(x, y), "interior pixel ({x}, {y})");
            }
        }

        r.set_pixels_per_point(2.0);
        let wide = render(&mut r, draw(true, 1.0));
        r.set_pixels_per_point(1.0);
        let cols = dark_columns(&plain, &wide, 32);
        eprintln!("outline at 2 px/pt, row 32: columns {cols:?}");
        assert!(
            cols.len() > narrow && cols.len() <= 5,
            "about 3 px wide: {cols:?}"
        );
        let core = cols.iter().any(|&x| {
            let p = wide.get_pixel(x, 32);
            (0..3).all(|i| p[i].abs_diff(0x20) <= 3)
        });
        assert!(core, "#202020 at the core: {cols:?}");

        let glass = render(&mut r, draw(false, 0.5));
        let glass_lined = render(&mut r, draw(true, 0.5));
        assert!(
            luma(glass_lined.get_pixel(32, 32)) + 30 < luma(glass.get_pixel(32, 32)),
            "the boundary darkens at opacity 0.5"
        );
        assert_eq!(glass_lined.get_pixel(10, 32), glass.get_pixel(10, 32));

        let darkest = (0..64)
            .filter(|&x| *plain.get_pixel(x, 32) != BG)
            .map(|x| luma(plain.get_pixel(x, 32)))
            .min()
            .unwrap();
        assert!(darkest > 200, "no outline when off: darkest {darkest}");

        for owner in [0.0, 1.0, 2.0] {
            owner_slab(&mut r, &device, &queue, |_| owner);
            let off = render(&mut r, draw(false, 1.0));
            let on = render(&mut r, draw(true, 1.0));
            assert_eq!(on, off, "owner {owner}: nothing to outline");
        }
    }

    #[test]
    fn strands_and_crosses_show_independently() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (min, max) = (Vec3::new(-1.0, -1.0, 0.4), Vec3::new(1.0, 1.0, 0.5));
        let (mesh, normals) = slab(min, max);
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        let cam = facing_z(min, max);
        let layers = [solid(LayerKey::Wt, SHARED_COLOR)];
        let z = 0.9;
        r.set_strands_with(
            &device,
            &[straight(
                Vec3::new(-0.6, 0.5, z),
                Vec3::new(0.6, 0.5, z),
                Animal::Wt,
            )],
        );
        r.set_crosses_with(
            &device,
            &[straight(
                Vec3::new(-0.6, -0.5, z),
                Vec3::new(0.6, -0.5, z),
                Animal::Ko,
            )],
        );
        let (wt, ko) = (WT_COLOR.0, KO_COLOR.0);
        for (show_strands, show_crosses) in
            [(true, true), (true, false), (false, true), (false, false)]
        {
            for on_top in [false, true] {
                let draw = StrandDraw {
                    width_px: 2.0,
                    on_top,
                    show_strands,
                    show_crosses,
                };
                let img = r
                    .render_rgba_with(
                        &device,
                        &queue,
                        [64, 64],
                        &cam,
                        &layers,
                        style(draw, Background::Plain),
                    )
                    .unwrap();
                let case =
                    format!("strands {show_strands}, crosses {show_crosses}, on_top {on_top}");
                assert_eq!(pixels_near(&img, wt).len() >= 20, show_strands, "{case}");
                assert_eq!(pixels_near(&img, ko).len() >= 20, show_crosses, "{case}");
            }
        }
    }

    #[test]
    fn crosses_draw_depth_tested() {
        use crate::app::palette::Preset;
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (min, max) = (Vec3::new(-1.0, -1.0, 0.4), Vec3::new(1.0, 1.0, 0.5));
        let (mesh, normals) = slab(min, max);
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        let cam = facing_z(min, max);
        let layers = [solid(LayerKey::Wt, WT_COLOR)];
        let cross_at = |z: f32| {
            [
                straight(Vec3::new(-0.3, 0.0, z), Vec3::new(0.3, 0.0, z), Animal::Ko),
                straight(Vec3::new(0.0, -0.3, z), Vec3::new(0.0, 0.3, z), Animal::Ko),
            ]
        };
        let frame = |r: &mut SceneRenderer, on_top: bool| {
            let draw = StrandDraw {
                width_px: 2.0,
                on_top,
                show_strands: true,
                show_crosses: true,
            };
            r.render_rgba_with(
                &device,
                &queue,
                [64, 64],
                &cam,
                &layers,
                style(draw, Background::Plain),
            )
            .unwrap()
        };
        let ko = KO_COLOR.0;

        r.set_crosses_with(&device, &cross_at(0.0));
        assert_eq!(r.cross_count(), 2);
        assert_eq!(r.segment_count(), 0, "crosses are not strands");
        for on_top in [false, true] {
            let img = frame(&mut r, on_top);
            assert!(pixels_near(&img, ko).is_empty(), "behind, on_top {on_top}");
        }

        r.set_crosses_with(&device, &cross_at(0.9));
        for on_top in [false, true] {
            let img = frame(&mut r, on_top);
            let shown = pixels_near(&img, ko).len();
            assert!(shown >= 20, "in front, on_top {on_top}: {shown}");
            let (x, _) = pixel_of(&cam, [64, 64], Vec3::new(-0.2, 0.0, 0.9));
            let rows = rows_at(&img, x as u32, ko);
            assert!((2..=3).contains(&rows.len()), "2 px wide: {rows:?}");
        }

        let fig6 = Preset::Figure6.palette();
        r.set_palette(&fig6);
        let img = frame(&mut r, false);
        assert!(pixels_near(&img, fig6.ko.0).len() >= 20, "#2FA82F cross");
        assert!(pixels_near(&img, [0xC8, 0xD8, 0x50]).is_empty());
        r.set_palette(&Preset::Default.palette());

        let none = r
            .render_rgba_with(
                &device,
                &queue,
                [64, 64],
                &cam,
                &layers,
                style(
                    StrandDraw {
                        width_px: 0.0,
                        on_top: false,
                        show_strands: true,
                        show_crosses: true,
                    },
                    Background::Plain,
                ),
            )
            .unwrap();
        assert!(pixels_near(&none, ko).is_empty());

        let uploads = r.uploads();
        r.set_crosses_with(&device, &[]);
        assert_eq!(r.cross_count(), 0);
        assert!(r.crosses.is_none(), "no buffer");
        assert_eq!(r.uploads(), uploads);
        let img = frame(&mut r, false);
        assert!(pixels_near(&img, ko).is_empty());
    }

    fn pattern(kind: SurfacePattern, size: f32, axis: Vec3) -> Pattern {
        Pattern::new(kind, size, DEFAULT_PATTERN_CONTRAST, axis)
    }

    const FACE_Z: f32 = 0.05;

    fn pattern_slab() -> Option<(SceneRenderer, wgpu::Device, wgpu::Queue, OrbitCamera)> {
        let (mut r, device, queue) = SceneRenderer::headless()?;
        let (mesh, normals) = slab(Vec3::new(-1.0, -1.0, -FACE_Z), Vec3::new(1.0, 1.0, FACE_Z));
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        r.set_scalars_with(&queue, LayerKey::Wt, &vec![1.0; mesh.positions.len()]);
        Some((r, device, queue, flat_cam()))
    }

    #[allow(clippy::too_many_arguments)]
    fn patterned(
        r: &mut SceneRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cam: &OrbitCamera,
        size: u32,
        layers: &[LayerDraw],
        p: Pattern,
        scale: f32,
    ) -> image::RgbaImage {
        r.set_pattern(p);
        let style = FrameStyle {
            strands: DRAW,
            background: Background::Plain,
            scale,
        };
        r.render_rgba_with(device, queue, [size, size], cam, layers, style)
            .expect("a frame")
    }

    fn lin(b: u8) -> f32 {
        srgb_to_linear(f32::from(b) / 255.0)
    }

    fn ratio(p: image::Rgba<u8>, q: image::Rgba<u8>, c: usize) -> f32 {
        lin(p[c]) / lin(q[c])
    }

    fn face_pixel(cam: &OrbitCamera, size: u32, x: f32, y: f32) -> (u32, u32) {
        let (px, py) = pixel_of(cam, [size, size], Vec3::new(x, y, FACE_Z));
        (px as u32, py as u32)
    }

    fn face_interior(cam: &OrbitCamera, size: u32) -> Vec<(u32, u32)> {
        let (x0, y0) = face_pixel(cam, size, -0.9, 0.9);
        let (x1, y1) = face_pixel(cam, size, 0.9, -0.9);
        (y0..=y1)
            .flat_map(|y| (x0..=x1).map(move |x| (x, y)))
            .collect()
    }

    #[test]
    fn checker_darkens_alternate_cells_and_keeps_the_hue() {
        let Some((mut r, device, queue, cam)) = pattern_slab() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let layers = [solid(LayerKey::Wt, WT_COLOR)];
        let size = 128;
        let mut frame = |p| patterned(&mut r, &device, &queue, &cam, size, &layers, p, 1.0);
        let plain = frame(Pattern::NONE);
        let none = frame(pattern(SurfacePattern::None, 0.25, Vec3::X));
        assert_eq!(none, plain);
        let worst = face_interior(&cam, size)
            .into_iter()
            .map(|(x, y)| rgb_diff(*none.get_pixel(x, y), *none.get_pixel(x + 1, y)))
            .max()
            .unwrap();
        assert!(worst <= 1, "None is uniform: neighbours differ by {worst}");

        let cell = 0.25;
        let checker = frame(pattern(SurfacePattern::Checker, cell, Vec3::X));
        let centre = |i: i32| -1.0 + cell * (i as f32 + 0.5);
        let cell_index = |v: f32| (v / cell).floor();
        let (mut dark, mut bright) = (0, 0);
        for i in 1..7 {
            for j in 1..7 {
                let (x, y) = (centre(i), centre(j));
                let (px, py) = face_pixel(&cam, size, x, y);
                let (p, q) = (*checker.get_pixel(px, py), *none.get_pixel(px, py));
                let odd = (cell_index(x) + cell_index(y) + cell_index(FACE_Z)) as i32 % 2 != 0;
                let want = if odd {
                    1.0 - DEFAULT_PATTERN_CONTRAST
                } else {
                    1.0
                };
                let (g, b) = (ratio(p, q, 1), ratio(p, q, 2));
                assert!(
                    (g - want).abs() < 0.03 && (b - want).abs() < 0.03,
                    "cell ({i}, {j}) at ({px}, {py}): {p:?} vs {q:?}, ratios {g:.3} {b:.3}, \
                     want {want}"
                );
                assert!((g - b).abs() < 0.03, "the hue stays: {g:.3} vs {b:.3}");
                assert_eq!(p[0], q[0], "no red appears");
                if odd {
                    dark += 1;
                } else {
                    bright += 1;
                }
            }
        }
        assert_eq!((dark, bright), (18, 18));
    }

    #[test]
    fn stripes_along_x_vary_only_along_x() {
        let Some((mut r, device, queue, cam)) = pattern_slab() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let layers = [solid(LayerKey::Wt, WT_COLOR)];
        let size = 128;
        let mut frame = |p| patterned(&mut r, &device, &queue, &cam, size, &layers, p, 1.0);
        let none = frame(Pattern::NONE);
        let band = 0.25;
        let stripes = frame(pattern(
            SurfacePattern::Stripes,
            band,
            Vec3::new(3.0, 0.0, 0.0),
        ));
        for i in 1..7 {
            let x = -1.0 + band * (i as f32 + 0.5);
            let want = if i % 2 == 1 {
                1.0 - DEFAULT_PATTERN_CONTRAST
            } else {
                1.0
            };
            for j in 1..15 {
                let y = -1.0 + 0.125 * (j as f32 + 0.5);
                let (px, py) = face_pixel(&cam, size, x, y);
                let b = ratio(*stripes.get_pixel(px, py), *none.get_pixel(px, py), 2);
                assert!(
                    (b - want).abs() < 0.03,
                    "band {i}, y {y}: ratio {b:.3}, want {want}"
                );
            }
        }
        let (px, _) = face_pixel(&cam, size, -1.0 + band * 2.5, 0.0);
        let (_, top) = face_pixel(&cam, size, 0.0, 0.9);
        let (_, bottom) = face_pixel(&cam, size, 0.0, -0.9);
        let ratios: Vec<f32> = (top..=bottom)
            .map(|py| ratio(*stripes.get_pixel(px, py), *none.get_pixel(px, py), 2))
            .collect();
        let spread = ratios.iter().copied().fold(f32::MIN, f32::max)
            - ratios.iter().copied().fold(f32::MAX, f32::min);
        assert!(spread < 0.02, "a column varies by {spread}");
    }

    fn ratio_spread(
        img: &image::RgbaImage,
        none: &image::RgbaImage,
        px: &[(u32, u32)],
    ) -> (f32, f32) {
        let ratios: Vec<f32> = px
            .iter()
            .map(|&(x, y)| ratio(*img.get_pixel(x, y), *none.get_pixel(x, y), 2))
            .collect();
        let n = ratios.len() as f32;
        let mean = ratios.iter().sum::<f32>() / n;
        let sd = (ratios.iter().map(|r| (r - mean).powi(2)).sum::<f32>() / n).sqrt();
        let spread = ratios.iter().copied().fold(f32::MIN, f32::max)
            - ratios.iter().copied().fold(f32::MAX, f32::min);
        (spread, sd)
    }

    #[test]
    fn cells_below_two_pixels_fade_to_the_mean() {
        let Some((mut r, device, queue, cam)) = pattern_slab() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let layers = [solid(LayerKey::Wt, WT_COLOR)];
        let size = 128;
        let interior = face_interior(&cam, size);
        let (left, _) = face_pixel(&cam, size, -1.0, 0.0);
        let (right, _) = face_pixel(&cam, size, 1.0, 0.0);
        let px_per_unit = (right - left) as f32 / 2.0;
        eprintln!("{px_per_unit:.1} px per unit");
        let mut frame =
            |p, size, scale| patterned(&mut r, &device, &queue, &cam, size, &layers, p, scale);
        let none = frame(Pattern::NONE, size, 1.0);
        let mean_shade = 1.0 - DEFAULT_PATTERN_CONTRAST / 2.0;
        for kind in [SurfacePattern::Checker, SurfacePattern::Stripes] {
            let tiny = frame(pattern(kind, 0.1 / px_per_unit, Vec3::X), size, 1.0);
            let ratios: Vec<f32> = interior
                .iter()
                .map(|&(x, y)| ratio(*tiny.get_pixel(x, y), *none.get_pixel(x, y), 2))
                .collect();
            let mean = ratios.iter().sum::<f32>() / ratios.len() as f32;
            let (spread, sd) = ratio_spread(&tiny, &none, &interior);
            eprintln!("{kind:?} tiny: mean {mean:.3}, sd {sd:.4}, spread {spread:.3}");
            assert!((mean - mean_shade).abs() < 0.02, "{kind:?}: mean {mean}");
            assert!(
                sd < 0.01 && spread < 0.04,
                "{kind:?}: sd {sd}, spread {spread}"
            );
            let big = frame(pattern(kind, 10.0 / px_per_unit, Vec3::X), size, 1.0);
            let (spread, _) = ratio_spread(&big, &none, &interior);
            assert!(spread > 0.3, "{kind:?}: visible cells, spread {spread}");
        }

        let cell = 3.0 / px_per_unit;
        let p = pattern(SurfacePattern::Stripes, cell, Vec3::X);
        let (view, _) = ratio_spread(&frame(p, size, 1.0), &none, &interior);
        let none2 = frame(Pattern::NONE, 2 * size, 2.0);
        let interior2 = face_interior(&cam, 2 * size);
        let (shot, _) = ratio_spread(&frame(p, 2 * size, 2.0), &none2, &interior2);
        eprintln!("3-px bands: spread {view:.3} in the view, {shot:.3} in the 2× screenshot");
        assert!(view > 0.05 && view < 0.3, "3 px is partly faded: {view}");
        assert!(
            (shot - view).abs() < 0.06,
            "view {view} vs screenshot {shot}"
        );
    }

    #[test]
    fn the_pattern_skips_scalar_layers_and_reaches_every_other_style() {
        let Some((mut r, device, queue, cam)) = pattern_slab() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let size = 64;
        let checker = pattern(SurfacePattern::Checker, 0.25, Vec3::X);
        let mut pair = |layers: &[LayerDraw]| {
            let off = patterned(
                &mut r,
                &device,
                &queue,
                &cam,
                size,
                layers,
                Pattern::NONE,
                1.0,
            );
            let on = patterned(&mut r, &device, &queue, &cam, size, layers, checker, 1.0);
            (off, on)
        };
        let (off, on) = pair(&[scalar_draw(
            LayerKey::Wt,
            MapKind::Sequential,
            0.0,
            2.0,
            None,
        )]);
        assert_eq!(on, off, "a Scalar layer keeps its value colours");
        let draw = |style, opacity| LayerDraw {
            key: LayerKey::Wt,
            model: Mat4::IDENTITY,
            style,
            opacity,
        };
        for (what, layer) in [
            ("Solid", draw(Style::Solid(SHARED_COLOR), 1.0)),
            ("Swatch", draw(Style::Swatch(Swatch::Ko), 1.0)),
            ("Owner", draw(Style::Owner { outline: true }, 1.0)),
            ("translucent Swatch", draw(Style::Swatch(Swatch::Wt), 0.5)),
        ] {
            let (off, on) = pair(&[layer]);
            let darker = off
                .pixels()
                .zip(on.pixels())
                .filter(|(p, q)| (0..3).all(|c| q[c] <= p[c]))
                .filter(|(p, q)| rgb_diff(**p, **q) > 10)
                .count();
            assert!(darker > 300, "{what}: {darker} darker pixels");
        }
    }

    #[test]
    fn luts_switch() {
        use crate::app::colormap::{lut_diverging, lut_sequential};
        use crate::app::palette::{DivergingScale, SequentialScale};
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (min, max) = (Vec3::new(-1.0, -1.0, -0.05), Vec3::new(1.0, 1.0, 0.05));
        let (mesh, normals) = slab(min, max);
        r.upload_with(&device, LayerKey::Wt, Geometry::of(&mesh, &normals));
        let cam = facing_z(min, max);
        let centre = |r: &mut SceneRenderer, map, value: f32| {
            r.set_scalars_with(&queue, LayerKey::Wt, &vec![value; mesh.positions.len()]);
            let draw = scalar_draw(LayerKey::Wt, map, -2.0, 2.0, None);
            *r.render_rgba_plain(&device, &queue, [64, 64], &cam, &[draw])
                .unwrap()
                .get_pixel(32, 32)
        };
        let rgb = |c: [u8; 4]| [c[0], c[1], c[2]];
        let check = |r: &mut SceneRenderer, d: DivergingScale, s: SequentialScale| {
            for (value, index) in [(2.0, 255), (-2.0, 0)] {
                let got = centre(r, MapKind::Diverging, value);
                assert_rgb_near(
                    got,
                    rgb(lut_diverging(d)[index]),
                    4,
                    &format!("{d:?}[{index}]"),
                );
                let got = centre(r, MapKind::Sequential, value);
                assert_rgb_near(
                    got,
                    rgb(lut_sequential(s)[index]),
                    4,
                    &format!("{s:?}[{index}]"),
                );
            }
        };
        check(&mut r, DivergingScale::RedBlue, SequentialScale::Viridis);
        r.set_luts(DivergingScale::PurpleOrange, SequentialScale::Magma);
        check(&mut r, DivergingScale::PurpleOrange, SequentialScale::Magma);
        let (a, b) = (
            lut_diverging(DivergingScale::RedBlue)[255],
            lut_diverging(DivergingScale::PurpleOrange)[255],
        );
        assert!((0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap() > 20);
        r.set_luts(DivergingScale::Spectral, SequentialScale::Greys);
        check(&mut r, DivergingScale::Spectral, SequentialScale::Greys);
        r.set_luts(DivergingScale::RedBlue, SequentialScale::Viridis);
        check(&mut r, DivergingScale::RedBlue, SequentialScale::Viridis);
    }

    fn uniform_for(style: Style, pattern: Pattern) -> DrawUniform {
        let colors = LinearPalette::new(&Palette::default());
        let ctx = DrawContext {
            view_proj: Mat4::IDENTITY,
            eye: Vec3::ZERO,
            oit_depth_unit: 1.0,
            colors: &colors,
            outline_half_px: 0.0,
            pattern,
            pattern_fade_px: PATTERN_FADE_PX,
        };
        let draw = LayerDraw {
            key: LayerKey::Wt,
            model: Mat4::IDENTITY,
            style,
            opacity: 1.0,
        };
        DrawUniform::new(&ctx, &draw)
    }

    fn with_contrast(p: Pattern, contrast: f32) -> Pattern {
        Pattern::new(p.kind, p.size, contrast, p.axis)
    }

    #[test]
    fn solid_colours_and_the_scalar_default_reach_the_gpu_as_these_linear_values() {
        let color = |style| uniform_for(style, Pattern::NONE).color.map(f32::to_bits);
        assert_eq!(color(Style::Solid(WT_COLOR)), [0, 0x3e2c4ed0, 0x3ee3f16b]);
        assert_eq!(color(Style::Solid(KO_COLOR)), [0x3f4a9282, 0x3eb18333, 0]);
        assert_eq!(color(Style::Solid(SHARED_COLOR)), [0x3ede4965; 3]);
        let scalar = Style::Scalar {
            map: MapKind::Sequential,
            min: 0.0,
            max: 1.0,
            contour: None,
        };
        assert_eq!(color(scalar), [0x3ede4965; 3]);
    }

    #[test]
    fn backgrounds_draw_as_these_bytes() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let cam = flat_cam();
        let mut render = |background| {
            r.render_rgba_with(
                &device,
                &queue,
                [64, 64],
                &cam,
                &[],
                style(DRAW, background),
            )
            .unwrap()
        };
        let dark = image::Rgba([0x1E, 0x1E, 0x1E, 255]);
        let light = image::Rgba([0x2A, 0x2A, 0x2A, 255]);
        assert!(render(Background::Plain).pixels().all(|p| *p == dark));
        let white = image::Rgba([0xFF; 4]);
        assert!(render(Background::White).pixels().all(|p| *p == white));
        let checker = render(Background::Checker {
            square_px: CHECKER_POINTS,
            origin_px: [0.0; 2],
        });
        assert_eq!(*checker.get_pixel(2, 2), dark);
        assert_eq!(*checker.get_pixel(18, 2), light);
    }

    #[test]
    fn owner_ids_outside_zero_to_two_draw_as_the_nearest_owner() {
        let Some((mut r, device, queue)) = SceneRenderer::headless() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let cam = flat_cam();
        let mut centre = |owner: f32| {
            owner_slab(&mut r, &device, &queue, |_| owner);
            *r.render_rgba_plain(&device, &queue, [64, 64], &cam, &[owner_draw(1.0)])
                .unwrap()
                .get_pixel(32, 32)
        };
        let [shared, wt, ko] = [0.0, 1.0, 2.0].map(&mut centre);
        assert!(shared != wt && wt != ko && ko != shared);
        for (owner, want) in [
            (-3.0, shared),
            (0.4, shared),
            (0.6, wt),
            (1.4, wt),
            (1.6, ko),
            (7.0, ko),
        ] {
            assert_eq!(centre(owner), want, "owner id {owner}");
        }
    }

    #[test]
    fn a_bad_pattern_size_or_stripe_axis_draws_no_pattern() {
        let bytes =
            |p: Pattern| bytemuck::bytes_of(&uniform_for(Style::Swatch(Swatch::Wt), p)).to_vec();
        let none = bytes(Pattern::NONE);
        let kinds = [
            SurfacePattern::None,
            SurfacePattern::Checker,
            SurfacePattern::Stripes,
        ];
        for size in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for kind in kinds {
                assert_eq!(bytes(pattern(kind, size, Vec3::X)), none, "{kind:?} {size}");
            }
        }
        for axis in [Vec3::ZERO, Vec3::NAN, Vec3::INFINITY, Vec3::splat(1e-30)] {
            let stripes = pattern(SurfacePattern::Stripes, 0.5, axis);
            assert_eq!(bytes(stripes), none, "stripes across {axis}");
        }
        let checker = pattern(SurfacePattern::Checker, 0.5, Vec3::ZERO);
        assert_ne!(bytes(checker), none, "the checker needs no axis");
        assert_eq!(bytes(pattern(SurfacePattern::None, 0.5, Vec3::X)), none);
    }

    #[test]
    fn pattern_terms_reach_the_gpu_as_these_values() {
        let terms = |p: Pattern| {
            let u = uniform_for(Style::Swatch(Swatch::Wt), p);
            (
                u.pattern,
                u.pattern_inv_size.to_bits(),
                u.pattern_contrast.to_bits(),
                u.stripe_axis_over_width.map(f32::to_bits),
            )
        };
        let axis = Vec3::new(1.0, 2.0, -3.0);
        let stripes = pattern(SurfacePattern::Stripes, 0.3, axis);
        assert_eq!(
            terms(stripes),
            (
                PATTERN_STRIPES,
                0x40555555,
                0x3eb33333,
                [0x3f64101b, 0x3fe4101b, 0xc02b0c14]
            )
        );
        let checker = pattern(SurfacePattern::Checker, 0.3, axis);
        assert_eq!(
            terms(checker),
            (PATTERN_CHECKER, 0x40555555, 0x3eb33333, [0; 3])
        );
        for (contrast, want) in [(f32::NAN, 0.0f32), (1.5, 1.0), (-0.5, 0.0), (0.25, 0.25)] {
            let (kind, _, got, _) = terms(with_contrast(checker, contrast));
            assert_eq!((kind, got), (PATTERN_CHECKER, want.to_bits()), "{contrast}");
        }
        let scalar = Style::Scalar {
            map: MapKind::Sequential,
            min: 0.0,
            max: 1.0,
            contour: None,
        };
        assert_eq!(
            bytemuck::bytes_of(&uniform_for(scalar, checker)),
            bytemuck::bytes_of(&uniform_for(scalar, Pattern::NONE)),
            "never on a Scalar layer"
        );
    }

    #[test]
    fn a_mesh_upload_keeps_its_scalars_only_at_the_same_vertex_count_and_holds_an_empty_one() {
        let Some(rs) = headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let mut r = SceneRenderer::new(&rs);
        let (mesh, normals) = unit_cube();
        let n = mesh.positions.len();
        let key = LayerKey::Wt;
        r.upload(&rs, key, Source::of(1), Geometry::of(&mesh, &normals));
        r.set_scalars(&rs, key, Source::of("s"), || vec![1.0; n]);
        let scalars_held = |r: &SceneRenderer| r.holds(Slot::Scalars(key), &Source::of("s"));
        assert!(scalars_held(&r));

        let moved: Vec<Vec3> = mesh.positions.iter().map(|p| *p * 2.0).collect();
        let same_count = Geometry {
            positions: &moved,
            ..Geometry::of(&mesh, &normals)
        };
        let (version, uploads) = (r.version(), r.uploads());
        r.upload(&rs, key, Source::of(2), same_count);
        assert_eq!((r.version(), r.uploads()), (version + 1, uploads + 1));
        assert!(scalars_held(&r), "the same vertex count keeps them");

        let mut grown = mesh.clone();
        grown.positions.push(Vec3::ZERO);
        r.upload(&rs, key, Source::of(3), Geometry::of(&grown, &normals));
        assert!(r.has_layer(key), "normals of another count are made again");
        assert!(!scalars_held(&r), "another vertex count forgets them");

        r.set_scalars(&rs, key, Source::of("s"), || vec![1.0; n + 1]);
        let (version, uploads) = (r.version(), r.uploads());
        let empty = Mesh::default();
        r.upload(&rs, key, Source::of(4), Geometry::of(&empty, &[]));
        assert!(!r.has_layer(key));
        assert_eq!((r.version(), r.uploads()), (version + 1, uploads));
        assert!(
            r.holds(Slot::Mesh(key), &Source::of(4)),
            "the empty source is held"
        );
        assert!(!scalars_held(&r), "and its layer's scalars forgotten");
        r.upload(&rs, key, Source::of(4), Geometry::of(&empty, &[]));
        assert_eq!(r.version(), version + 1, "so it is not tried again");
    }

    #[test]
    fn scalars_for_a_missing_layer_or_of_the_wrong_length_change_nothing_drawn() {
        let Some(rs) = headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let mut r = SceneRenderer::new(&rs);
        let key = LayerKey::Union;
        let made = std::cell::Cell::new(0);
        let version = r.version();
        r.set_scalars(&rs, key, Source::of(1), || {
            made.set(made.get() + 1);
            vec![1.0; 8]
        });
        assert_eq!(made.get(), 1, "the values are made even with no layer");
        assert_eq!(r.version(), version);
        assert!(r.holds(Slot::Scalars(key), &Source::of(1)));

        let (min, max) = (Vec3::new(-1.0, -1.0, -0.05), Vec3::new(1.0, 1.0, 0.05));
        let (mesh, normals) = slab(min, max);
        let n = mesh.positions.len();
        r.upload(&rs, key, Source::of(1), Geometry::of(&mesh, &normals));
        let cam = facing_z(min, max);
        let draw = [scalar_draw(key, MapKind::Sequential, 0.0, 1.0, None)];
        let centre = |r: &mut SceneRenderer| {
            let img = r.render_rgba_with(
                &rs.device,
                &rs.queue,
                [16, 16],
                &cam,
                &draw,
                style(DRAW, Background::Plain),
            );
            *img.expect("a 16×16 frame").get_pixel(8, 8)
        };
        let zero = centre(&mut r);
        r.set_scalars(&rs, key, Source::of(2), || vec![1.0; n]);
        let one = centre(&mut r);
        assert_ne!(one, zero);
        let version = r.version();
        r.set_scalars(&rs, key, Source::of(3), || vec![0.0; n - 1]);
        assert_eq!(r.version(), version);
        assert!(r.holds(Slot::Scalars(key), &Source::of(3)));
        assert_eq!(centre(&mut r), one, "the scalars drawn stay");
    }
}
