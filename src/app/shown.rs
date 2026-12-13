use super::camera::OrbitCamera;
use super::chain::{Chain, Comparisons, CrossState, Demand, Glyphs, Stamp, StrandsKey};
use super::colormap::{
    self, distance_extent, thickness_extent, ColorBar, ContourSpacing, KeyEntry, SwatchKey,
    ThicknessMode,
};
use super::look::{
    Bases, DistanceRange, GlyphSpacing, Look, NestedMode, OverlayLook, SizeOption, Voxel, WtExtent,
    WtWall,
};
use super::names::SurfaceNames;
use super::palette::{DivergingScale, Palette, SequentialScale, StripeAxis};
#[cfg(test)]
use super::render::Slot;
use super::render::{
    self, Background, Geometry, LayerDraw, LayerKey, MapKind, MeshRefusal, MeshUpload, Pattern,
    ScalarsUpload, SceneRenderer, Source, StrandDraw, Style, Swatch,
};
use super::{PerRole, Role, ViewMode};
use crate::align::FitKind;
use crate::compare::{FitComparison, Prepared};
use crate::nested::{NestedSurfaces, Strand};
use glam::{Mat4, Vec3};
use std::cell::RefCell;

pub(super) const STRAND_WIDTH_POINTS: f32 = 2.0;

#[derive(Default)]
pub(super) struct ShownScene {
    renderer: Option<SceneRenderer>,
    scalars: ScalarMemo,
}

impl ShownScene {
    pub(super) fn of<'a>(&'a self, chain: &'a Chain, look: &'a Look) -> Shown<'a> {
        Shown {
            chain,
            look,
            scalars: &self.scalars,
        }
    }

    pub(super) fn sync(&mut self, rs: &egui_wgpu::RenderState, chain: &Chain, look: &Look) {
        let renderer = self.renderer.get_or_insert_with(|| SceneRenderer::new(rs));
        let shown = Shown {
            chain,
            look,
            scalars: &self.scalars,
        };
        shown.fills().apply(rs, renderer, look, shown.pattern());
    }

    pub(super) fn paint(
        &mut self,
        rs: &egui_wgpu::RenderState,
        size_px: [u32; 2],
        camera: &OrbitCamera,
        pixels_per_point: f32,
        frame: &ShownFrame,
    ) -> Option<egui::TextureId> {
        let renderer = self.renderer.as_mut()?;
        renderer.set_pixels_per_point(pixels_per_point);
        renderer.paint(
            rs,
            size_px,
            camera,
            &frame.layers,
            frame.strands,
            frame.background,
        )
    }

    pub(super) fn renderer_mut(&mut self) -> Option<&mut SceneRenderer> {
        self.renderer.as_mut()
    }

    #[cfg(test)]
    pub(super) fn renderer(&self) -> Option<&SceneRenderer> {
        self.renderer.as_ref()
    }

    #[cfg(test)]
    pub(super) fn holds(&self, chain: &Chain, look: &Look, slot: Slot) -> bool {
        let wanted = self.of(chain, look).fills().source(slot);
        match (&self.renderer, wanted) {
            (Some(renderer), Some(source)) => renderer.holds(slot, &source),
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ShownFrame {
    pub(super) layers: Vec<LayerDraw>,
    pub(super) strands: StrandDraw,
    pub(super) background: Background,
    pub(super) bar: Option<ColorBar>,
    pub(super) key: Option<SwatchKey>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ShownScalars {
    pub(super) selection: Selection,
    pub(super) extent: f32,
}

#[derive(Clone, PartialEq)]
struct ScalarKey {
    selection: Selection,
    fit: FitKind,
    comparisons: Stamp<Comparisons>,
    wt: Stamp<Prepared>,
    ko: Stamp<Prepared>,
}

struct ScalarState {
    key: ScalarKey,
    extent: f32,
}

#[derive(Default)]
struct ScalarMemo(RefCell<Option<ScalarState>>);

#[derive(Clone, Copy)]
pub(super) struct ShownGeometry<'a> {
    pub(super) geometry: Geometry<'a>,
    pub(super) smoothed: bool,
}

struct ShownMesh<T> {
    source: Stamp<T>,
    smoothed: bool,
}

impl<T> Clone for ShownMesh<T> {
    fn clone(&self) -> Self {
        ShownMesh {
            source: self.source.clone(),
            smoothed: self.smoothed,
        }
    }
}

impl<T> PartialEq for ShownMesh<T> {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source && self.smoothed == other.smoothed
    }
}

pub(super) fn nested_key(
    palette: &Palette,
    mode: NestedMode,
    crosses: bool,
    names: &SurfaceNames,
) -> SwatchKey {
    let shared = match mode {
        NestedMode::Solid => "Where they meet",
        NestedMode::SeeThrough => "Where they meet, and inside both",
    };
    let cross = |rgb: super::Rgb| crosses.then_some(rgb.0);
    let entries = [
        (palette.wt, names.fill("{1} outside {2}"), cross(palette.ko)),
        (palette.ko, names.fill("{2} outside {1}"), cross(palette.wt)),
        (palette.overlap, shared.to_string(), None),
    ];
    SwatchKey {
        entries: entries
            .into_iter()
            .map(|(rgb, label, cross)| KeyEntry {
                rgb: rgb.0,
                label,
                cross,
            })
            .collect(),
    }
}

pub(super) fn overlay_key(palette: &Palette, names: &SurfaceNames) -> SwatchKey {
    let entries = [
        (palette.wt, names.fill("{1}")),
        (palette.ko, names.fill("{2}")),
    ];
    SwatchKey {
        entries: entries
            .into_iter()
            .map(|(rgb, label)| KeyEntry {
                rgb: rgb.0,
                label,
                cross: None,
            })
            .collect(),
    }
}

struct Scalars<'a> {
    selection: Selection,
    key: ScalarKey,
    wt: &'a Prepared,
    ko: &'a Prepared,
    fit: &'a FitComparison,
}

#[derive(Clone, Copy)]
pub(super) struct Shown<'a> {
    chain: &'a Chain,
    look: &'a Look,
    scalars: &'a ScalarMemo,
}

impl<'a> Shown<'a> {
    pub(super) fn frame(
        &self,
        pixels_per_point: f32,
        origin_px: [f32; 2],
        units: &str,
        names: &SurfaceNames,
    ) -> ShownFrame {
        ShownFrame {
            layers: self.layers(),
            strands: self.strands(pixels_per_point),
            background: self.background(pixels_per_point, origin_px),
            bar: self.color_bar(units, names),
            key: self.key(names),
        }
    }

    pub(super) fn key(&self, names: &SurfaceNames) -> Option<SwatchKey> {
        let overlay = &self.look.overlay;
        let both = overlay.show_wt && overlay.show_ko && self.chain.object(Role::Ko).is_some();
        match self.view() {
            ViewMode::Overlay if both => Some(overlay_key(&self.look.palette, names)),
            _ => self.nested_key(names),
        }
    }

    pub(super) fn nested_key(&self, names: &SurfaceNames) -> Option<SwatchKey> {
        (self.view() == ViewMode::Nested).then(|| {
            let nested = &self.look.nested;
            nested_key(&self.look.palette, nested.mode, nested.show_crosses, names)
        })
    }

    pub(super) fn view(&self) -> ViewMode {
        if self.view_layers().is_some() {
            self.look.view
        } else {
            ViewMode::Overlay
        }
    }

    pub(super) fn subject(&self, names: &SurfaceNames) -> String {
        match (self.view(), self.selection()) {
            (ViewMode::Nested, _) => names.fill("Nested — {1} and {2}"),
            (ViewMode::Distance | ViewMode::Thickness, Some(selection)) => {
                names.fill(selection.caption())
            }
            _ => names.fill("Overlay — {1} and {2}"),
        }
    }

    pub(super) fn layers(&self) -> Vec<LayerDraw> {
        self.view_layers().unwrap_or_else(|| {
            overlay_layers(
                &self.look.overlay,
                self.chain.object(Role::Wt).is_some(),
                self.chain.ko_model(),
            )
        })
    }

    fn view_layers(&self) -> Option<Vec<LayerDraw>> {
        match self.look.view {
            ViewMode::Distance | ViewMode::Thickness => self.scalar_layers(),
            ViewMode::Nested => self.nested_layers(),
            ViewMode::Overlay => None,
        }
    }

    fn selection(&self) -> Option<Selection> {
        match self.look.view {
            ViewMode::Distance => Some(Selection::Distance(self.look.distance.show)),
            ViewMode::Thickness => Some(Selection::Thickness(self.look.thickness.mode)),
            ViewMode::Overlay | ViewMode::Nested => None,
        }
    }

    pub(super) fn scalars(&self) -> Option<ShownScalars> {
        let Some(shown) = self.shown_scalars() else {
            *self.scalars.0.borrow_mut() = None;
            return None;
        };
        let mut memo = self.scalars.0.borrow_mut();
        let extent = match &*memo {
            Some(state) if state.key == shown.key => state.extent,
            _ => {
                let extent = shown
                    .selection
                    .default_extent(shown.wt, shown.ko, shown.fit);
                *memo = Some(ScalarState {
                    key: shown.key,
                    extent,
                });
                extent
            }
        };
        Some(ShownScalars {
            selection: shown.selection,
            extent,
        })
    }

    #[cfg(test)]
    pub(super) fn force_extent(&self, extent: f32) {
        self.scalars().expect("scalars shown");
        if let Some(state) = self.scalars.0.borrow_mut().as_mut() {
            state.extent = extent;
        }
    }

    fn shown_scalars(&self) -> Option<Scalars<'a>> {
        let selection = self.selection()?;
        let pair = self.chain.compared_pair()?;
        let fit = pair.active_comparison()?;
        Some(Scalars {
            selection,
            key: ScalarKey {
                selection,
                fit: pair.active,
                comparisons: Stamp::of(pair.comparisons),
                wt: Stamp::of(pair.wt),
                ko: Stamp::of(pair.ko),
            },
            wt: pair.wt,
            ko: pair.ko,
            fit,
        })
    }

    pub(super) fn scalar_style(&self) -> Option<Style> {
        let ShownScalars { selection, extent } = self.scalars()?;
        let (extent, spacing) = match selection {
            Selection::Distance(_) => {
                let (range, spacing) = self.look.distance.in_units(extent);
                (range.or(extent), spacing)
            }
            Selection::Thickness(_) => (extent, ContourSpacing::Auto),
        };
        Some(colormap::scalar_style(
            selection.map(),
            extent,
            spacing,
            selection.has_contours(),
        ))
    }

    pub(super) fn color_bar(&self, units: &str, names: &SurfaceNames) -> Option<ColorBar> {
        let ShownScalars { selection, .. } = self.scalars()?;
        ColorBar::for_style(
            &self.scalar_style()?,
            (self.look.diverging, self.look.sequential),
            units,
            Some(names.fill(&selection.note(self.look.diverging, self.look.sequential))),
        )
    }

    fn scalar_layers(&self) -> Option<Vec<LayerDraw>> {
        let ShownScalars { selection, .. } = self.scalars()?;
        let style = self.scalar_style()?;
        let model = |role: Role| match role {
            Role::Wt => Some(Mat4::IDENTITY),
            Role::Ko => self.chain.ko_model(),
        };
        let shown = selection.shown();
        let other_opacity = match selection {
            Selection::Distance(_) => self.look.distance.other_opacity,
            Selection::Thickness(_) => self.look.thickness.other_opacity,
        };
        let mut layers = vec![LayerDraw {
            key: shown.layer(),
            model: model(shown)?,
            style,
            opacity: 1.0,
        }];
        let other = shown.other();
        if other_opacity > 0.0 {
            layers.push(LayerDraw {
                key: other.layer(),
                model: model(other)?,
                style: Style::Swatch(other.swatch()),
                opacity: other_opacity.min(1.0),
            });
        }
        Some(layers)
    }

    fn nested_layers(&self) -> Option<Vec<LayerDraw>> {
        self.chain.results().nested?;
        let union = |opacity| LayerDraw {
            key: LayerKey::Union,
            model: Mat4::IDENTITY,
            style: Style::Owner {
                outline: self.look.nested.outline,
            },
            opacity,
        };
        Some(match self.look.nested.mode {
            NestedMode::Solid => vec![union(1.0)],
            NestedMode::SeeThrough => vec![
                LayerDraw {
                    key: LayerKey::Intersection,
                    model: Mat4::IDENTITY,
                    style: Style::Swatch(Swatch::Overlap),
                    opacity: 1.0,
                },
                union(self.look.nested.union_opacity),
            ],
        })
    }

    pub(super) fn strands(&self, pixels_per_point: f32) -> StrandDraw {
        let nested = self.look.view == ViewMode::Nested;
        StrandDraw {
            width_px: STRAND_WIDTH_POINTS * pixels_per_point,
            on_top: self.look.nested.mode == NestedMode::Solid,
            show_strands: nested && self.glyphs().is_some(),
            show_crosses: nested && self.look.nested.show_crosses && self.crosses().is_some(),
        }
    }

    pub(super) fn background(&self, pixels_per_point: f32, origin_px: [f32; 2]) -> Background {
        if self.look.checkerboard {
            Background::Checker {
                square_px: render::CHECKER_POINTS * pixels_per_point,
                origin_px,
            }
        } else {
            Background::Plain
        }
    }

    pub(super) fn bases(&self) -> Bases {
        Bases {
            voxel: self.chain.comparison_voxel().map(Voxel),
            wt_wall: self.chain.wt_wall().map(WtWall),
            wt_extent: self.pattern_extent().map(WtExtent),
            built_glyph_spacing: self
                .chain
                .results()
                .nested
                .map(|n| GlyphSpacing(n.glyphs.spacing)),
            distance_extent: match self.scalars() {
                Some(ShownScalars {
                    selection: Selection::Distance(_),
                    extent,
                }) => Some(DistanceRange(extent)),
                _ => None,
            },
        }
    }

    pub(super) fn size(&self, option: SizeOption) -> Option<f32> {
        self.look.sizes.value(option, &self.bases())
    }

    pub(super) fn demand(&self) -> Demand {
        let nested = self.look.view == ViewMode::Nested;
        Demand {
            nested,
            crosses: nested && self.look.nested.show_crosses,
            smoothing: self.look.smooth_surfaces,
            glyph_spacing: self.size(SizeOption::GlyphSpacing),
            max_gap: self.size(SizeOption::MaxGap),
            cross_spacing: self.size(SizeOption::CrossSpacing),
            cross_size: self.size(SizeOption::CrossSize),
        }
    }

    pub(super) fn crosses(&self) -> Option<&'a CrossState> {
        self.chain.crosses_for(&self.demand())
    }

    pub(super) fn glyphs(&self) -> Option<&'a Glyphs> {
        self.chain.glyphs_at(self.size(SizeOption::GlyphSpacing))
    }

    fn pattern_extent(&self) -> Option<f32> {
        let (lo, hi) = self.chain.object(Role::Wt)?.bounds;
        Some((hi - lo).max_element()).filter(|e| e.is_finite() && *e > 0.0)
    }

    pub(super) fn pattern(&self) -> Pattern {
        let (Some(wt), Some(size)) = (
            self.chain.object(Role::Wt),
            self.size(SizeOption::PatternSize),
        ) else {
            return Pattern::NONE;
        };
        let axis = match self.look.stripe_axis {
            StripeAxis::X => Vec3::X,
            StripeAxis::Y => Vec3::Y,
            StripeAxis::Z => Vec3::Z,
            StripeAxis::WtPrincipalAxis => wt.long_axis,
        };
        Pattern::new(
            self.look.surface_pattern,
            size,
            self.look.pattern_contrast.get(),
            axis,
        )
    }

    pub(super) fn mesh(&self, key: LayerKey) -> Option<ShownGeometry<'a>> {
        let (geometry, smoothed) = self.chain.shown_mesh(key, self.look.smooth_surfaces)?;
        Some(ShownGeometry { geometry, smoothed })
    }

    fn fills(&self) -> Fills<'a> {
        let objects = PerRole([Role::Wt, Role::Ko].map(|role| {
            let upload = || {
                let p = self.chain.object(role)?;
                let ShownGeometry { geometry, smoothed } = self.mesh(role.layer())?;
                let source = ShownMesh {
                    source: Stamp::of(p),
                    smoothed,
                };
                Some((source, geometry))
            };
            upload().map_or(UploadOrRemove::Remove, UploadOrRemove::Upload)
        }));
        Fills {
            objects,
            scalars: self
                .shown_scalars()
                .map_or(UploadOrKeep::Keep, UploadOrKeep::Upload),
            nested: self.nested_fills(),
        }
    }

    fn nested_fills(&self) -> NestedFills<'a> {
        let Some(state) = self.chain.results().nested else {
            return NestedFills::Free;
        };
        if self.look.view != ViewMode::Nested {
            return NestedFills::Keep;
        }
        let Some(union) = self.mesh(LayerKey::Union) else {
            return NestedFills::Keep;
        };
        NestedFills::Show(NestedShow {
            union_smoothing_source: ShownMesh {
                source: Stamp::of(&state.surfaces),
                smoothed: union.smoothed,
            },
            intersection: self.mesh(LayerKey::Intersection).map(|m| m.geometry),
            union: self.mesh(LayerKey::Union).map(|m| m.geometry),
            surfaces: &state.surfaces,
            strands_key: StrandsKey {
                seeds: Stamp::of(&state.glyphs.seeds),
                max_gap: state.glyphs.strands.max_gap,
            },
            strands: &state.glyphs.strands.lines,
            crosses: self
                .crosses()
                .map_or(UploadOrKeep::Keep, UploadOrKeep::Upload),
        })
    }
}

struct Fills<'a> {
    objects: PerRole<UploadOrRemove<(ShownMesh<Prepared>, Geometry<'a>)>>,
    scalars: UploadOrKeep<Scalars<'a>>,
    nested: NestedFills<'a>,
}

enum UploadOrRemove<T> {
    Upload(T),
    Remove,
}

enum UploadOrKeep<T> {
    Upload(T),
    Keep,
}

enum NestedFills<'a> {
    Free,
    Keep,
    Show(NestedShow<'a>),
}

struct NestedShow<'a> {
    union_smoothing_source: ShownMesh<NestedSurfaces>,
    intersection: Option<Geometry<'a>>,
    union: Option<Geometry<'a>>,
    surfaces: &'a NestedSurfaces,
    strands_key: StrandsKey,
    strands: &'a [Strand],
    crosses: UploadOrKeep<&'a CrossState>,
}

impl Fills<'_> {
    fn apply(
        self,
        rs: &egui_wgpu::RenderState,
        renderer: &mut SceneRenderer,
        look: &Look,
        pattern: Pattern,
    ) {
        if renderer.palette() != &look.palette {
            renderer.set_palette(&look.palette);
        }
        renderer.set_luts(look.diverging, look.sequential);
        renderer.set_pattern(pattern);
        for role in [Role::Wt, Role::Ko] {
            match &self.objects[role] {
                UploadOrRemove::Upload((source, geometry)) => {
                    let key = role.layer();
                    let upload = renderer.upload(rs, key, Source::of(source.clone()), *geometry);
                    warn_if_refused(key, upload);
                }
                UploadOrRemove::Remove => renderer.remove(role.layer()),
            }
        }
        match &self.scalars {
            UploadOrKeep::Upload(s) => {
                let layer = s.selection.shown().layer();
                let written = renderer.set_scalars(rs, layer, Source::of(s.key.clone()), || {
                    s.selection.scalars(s.wt, s.ko, s.fit)
                });
                warn_if_miscounted(layer, written);
            }
            UploadOrKeep::Keep => {}
        }
        match self.nested {
            NestedFills::Free => {
                renderer.remove(LayerKey::Intersection);
                renderer.remove(LayerKey::Union);
                renderer.remove_lines();
            }
            NestedFills::Keep => {}
            NestedFills::Show(n) => {
                for (key, geometry) in [
                    (LayerKey::Intersection, n.intersection),
                    (LayerKey::Union, n.union),
                ] {
                    if let Some(geometry) = geometry {
                        let upload = renderer.upload(
                            rs,
                            key,
                            Source::of(n.union_smoothing_source.clone()),
                            geometry,
                        );
                        warn_if_refused(key, upload);
                    }
                }
                let owners = || -> Vec<f32> {
                    let owner = n.surfaces.union.owners();
                    owner.iter().map(|&o| render::owner_scalar(o)).collect()
                };
                let surfaces = Source::of(n.union_smoothing_source.source.clone());
                let written = renderer.set_scalars(rs, LayerKey::Union, surfaces, owners);
                warn_if_miscounted(LayerKey::Union, written);
                renderer.set_strands(rs, Source::of(n.strands_key), n.strands);
                match n.crosses {
                    UploadOrKeep::Upload(c) => {
                        renderer.set_crosses(rs, Source::of(c.key.clone()), &c.crosses);
                    }
                    UploadOrKeep::Keep => {}
                }
            }
        }
    }

    #[cfg(test)]
    fn source(&self, slot: Slot) -> Option<Source> {
        let nested = match &self.nested {
            NestedFills::Show(n) => Some(n),
            NestedFills::Free | NestedFills::Keep => None,
        };
        match slot {
            Slot::Mesh(LayerKey::Wt) => self.object_source(Role::Wt),
            Slot::Mesh(LayerKey::Ko) => self.object_source(Role::Ko),
            Slot::Mesh(key) => nested
                .filter(|n| match key {
                    LayerKey::Intersection => n.intersection.is_some(),
                    _ => n.union.is_some(),
                })
                .map(|n| n.union_smoothing_source.clone())
                .map(Source::of),
            Slot::Scalars(LayerKey::Union) => {
                nested.map(|n| Source::of(n.union_smoothing_source.source.clone()))
            }
            Slot::Scalars(key) => match &self.scalars {
                UploadOrKeep::Upload(s) if s.selection.shown().layer() == key => {
                    Some(Source::of(s.key.clone()))
                }
                _ => None,
            },
            Slot::Strands => nested.map(|n| Source::of(n.strands_key.clone())),
            Slot::Crosses => nested.and_then(|n| match &n.crosses {
                UploadOrKeep::Upload(c) => Some(Source::of(c.key.clone())),
                UploadOrKeep::Keep => None,
            }),
        }
    }

    #[cfg(test)]
    fn object_source(&self, role: Role) -> Option<Source> {
        match &self.objects[role] {
            UploadOrRemove::Upload((source, _)) => Some(Source::of(source.clone())),
            UploadOrRemove::Remove => None,
        }
    }
}

fn warn_if_refused(key: LayerKey, upload: MeshUpload) {
    match upload {
        MeshUpload::Refused(MeshRefusal::TooManyTriangles) => {
            log::warn!("{key:?}: too many triangles to draw");
        }
        MeshUpload::Refused(MeshRefusal::OverBufferLimit { max_bytes }) => {
            log::warn!("{key:?}: mesh exceeds the GPU buffer limit of {max_bytes} bytes");
        }
        MeshUpload::Refused(MeshRefusal::Empty)
        | MeshUpload::AlreadyHeld
        | MeshUpload::Uploaded(_) => {}
    }
}

fn warn_if_miscounted(key: LayerKey, written: ScalarsUpload) {
    match written {
        ScalarsUpload::WrongCount { values, vertices } => {
            log::warn!("{key:?}: {values} scalars for {vertices} vertices; ignored");
        }
        ScalarsUpload::AlreadyHeld | ScalarsUpload::Written | ScalarsUpload::NoLayer => {}
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    Distance(Role),
    Thickness(ThicknessMode),
}

impl Selection {
    pub fn shown(self) -> Role {
        match self {
            Selection::Distance(role) => role,
            Selection::Thickness(ThicknessMode::Ko) => Role::Ko,
            Selection::Thickness(_) => Role::Wt,
        }
    }

    pub fn map(self) -> MapKind {
        match self {
            Selection::Thickness(ThicknessMode::Wt | ThicknessMode::Ko) => MapKind::Sequential,
            _ => MapKind::Diverging,
        }
    }

    pub fn note(self, diverging: DivergingScale, sequential: SequentialScale) -> String {
        match self {
            Selection::Distance(role) => {
                let (this, other) = match role {
                    Role::Wt => ("{1}", "{2}"),
                    Role::Ko => ("{2}", "{1}"),
                };
                format!(
                    "Signed distance; {} = {this} lies outside {other}.",
                    diverging.high_end_name()
                )
            }
            Selection::Thickness(ThicknessMode::Difference) => format!(
                "{{1}} minus {{2}} thickness at the closest {{2}} point; {} = {{1}} thicker. In \
                 original units; the scaled fit does not rescale it.",
                diverging.high_end_name()
            ),
            Selection::Thickness(_) => format!(
                "Median thickness along inward rays; {} = thicker. In original units; the scaled \
                 fit does not rescale it.",
                sequential.high_end_name()
            ),
        }
    }

    pub fn caption(self) -> &'static str {
        match self {
            Selection::Distance(Role::Wt) => "Distance — {1} to {2}",
            Selection::Distance(Role::Ko) => "Distance — {2} to {1}",
            Selection::Thickness(ThicknessMode::Wt) => "Thickness — {1}",
            Selection::Thickness(ThicknessMode::Ko) => "Thickness — {2}",
            Selection::Thickness(ThicknessMode::Difference) => "Thickness — {1} − {2}",
        }
    }

    pub fn has_contours(self) -> bool {
        matches!(self, Selection::Distance(_))
    }

    pub fn scalars<'a>(
        self,
        wt: &'a Prepared,
        ko: &'a Prepared,
        fit: &'a FitComparison,
    ) -> &'a [f32] {
        match self {
            Selection::Distance(Role::Wt) => &fit.wt_to_ko.distance,
            Selection::Distance(Role::Ko) => &fit.ko_to_wt.distance,
            Selection::Thickness(ThicknessMode::Wt) => &wt.thickness,
            Selection::Thickness(ThicknessMode::Ko) => &ko.thickness,
            Selection::Thickness(ThicknessMode::Difference) => &fit.thickness_diff_unscaled,
        }
    }

    pub fn default_extent(self, wt: &Prepared, ko: &Prepared, fit: &FitComparison) -> f32 {
        match self {
            Selection::Distance(Role::Wt) => distance_extent(&fit.wt_to_ko.distance, &wt.areas),
            Selection::Distance(Role::Ko) => {
                distance_extent(&fit.ko_to_wt.distance, &fit.ko_aligned.vertex_areas())
            }
            Selection::Thickness(ThicknessMode::Difference) => {
                distance_extent(&fit.thickness_diff_unscaled, &wt.areas)
            }
            Selection::Thickness(_) => {
                thickness_extent(&wt.thickness, &wt.areas, &ko.thickness, &ko.areas)
            }
        }
    }
}

pub(super) fn overlay_layers(
    look: &OverlayLook,
    wt: bool,
    ko_model: Option<Mat4>,
) -> Vec<LayerDraw> {
    let wt = (wt && look.show_wt).then_some(LayerDraw {
        key: LayerKey::Wt,
        model: Mat4::IDENTITY,
        style: Style::Swatch(Swatch::Wt),
        opacity: look.wt_opacity,
    });
    let ko = ko_model.filter(|_| look.show_ko).map(|model| LayerDraw {
        key: LayerKey::Ko,
        model,
        style: Style::Swatch(Swatch::Ko),
        opacity: look.ko_opacity,
    });
    wt.into_iter().chain(ko).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{compared_spheres, nested_pair};
    use crate::app::CompareApp;

    fn wants(app: &CompareApp, slot: Slot) -> Option<Source> {
        app.shown().fills().source(slot)
    }

    fn nested_fills(app: &CompareApp) -> &'static str {
        match app.shown().fills().nested {
            NestedFills::Free => "free",
            NestedFills::Keep => "keep",
            NestedFills::Show(_) => "show",
        }
    }

    #[test]
    fn the_scalars_wanted_follow_the_selection_and_not_the_look_around_it() {
        let (mut app, _dir) = compared_spheres("shown-scalars");
        let objects = [Slot::Mesh(LayerKey::Wt), Slot::Mesh(LayerKey::Ko)];
        assert!(objects.iter().all(|&slot| wants(&app, slot).is_some()));
        assert!(
            wants(&app, Slot::Scalars(LayerKey::Wt)).is_none(),
            "Overlay"
        );

        app.look.view = ViewMode::Distance;
        let on_wt = wants(&app, Slot::Scalars(LayerKey::Wt)).expect("distance on WT");
        assert!(wants(&app, Slot::Scalars(LayerKey::Ko)).is_none());
        app.look.distance.other_opacity = 0.5;
        app.look.distance.range = crate::app::look::Size::times(0.5);
        assert!(wants(&app, Slot::Scalars(LayerKey::Wt)) == Some(on_wt));

        app.look.distance.show = Role::Ko;
        assert!(wants(&app, Slot::Scalars(LayerKey::Wt)).is_none());
        let on_ko = wants(&app, Slot::Scalars(LayerKey::Ko)).expect("distance on KO");
        app.look.view = ViewMode::Thickness;
        app.look.thickness.mode = ThicknessMode::Ko;
        let thickness = wants(&app, Slot::Scalars(LayerKey::Ko)).expect("thickness of KO");
        assert!(thickness != on_ko, "another field on the same layer");
    }

    #[test]
    fn the_scalar_range_is_kept_while_its_selection_and_pair_hold() {
        let (mut app, _dir) = compared_spheres("shown-memo");
        app.look.view = ViewMode::Distance;
        let first = app.shown().scalars().expect("scalars shown");
        assert_eq!(first.selection, Selection::Distance(Role::Wt));
        assert!(first.extent > 0.0);
        app.shown().force_extent(123.0);
        app.look.distance.other_opacity = 0.5;
        assert_eq!(app.shown().scalars().unwrap().extent, 123.0, "kept");
        assert_eq!(
            app.shown().bases().distance_extent.map(|d| d.0),
            Some(123.0),
            "the sliders' base reads it too"
        );

        app.look.distance.show = Role::Ko;
        let ko = app.shown().scalars().unwrap();
        assert_eq!(ko.selection, Selection::Distance(Role::Ko));
        assert_ne!(ko.extent, 123.0, "worked out again for KO");
        app.look.distance.show = Role::Wt;
        assert_eq!(app.shown().scalars().unwrap(), first, "and again for WT");

        app.look.view = ViewMode::Overlay;
        assert_eq!(app.shown().scalars(), None);
        assert_eq!(app.shown().color_bar("µm", &app.names), None);
        assert_eq!(app.shown().bases().distance_extent, None);
    }

    #[test]
    fn the_view_and_the_png_describe_the_same_frame() {
        let (mut app, _dir) = compared_spheres("shown-frame");
        app.look.view = ViewMode::Distance;
        app.look.distance.other_opacity = 0.4;
        app.look.checkerboard = true;
        let run = app.export_run().expect("compared");
        let ppp = run.view.pixels_per_point;
        let frame = app.shown().frame(ppp, [0.0; 2], &app.units, &app.names);
        assert_eq!(
            (&run.view.layers, run.view.strands, run.view.background),
            (&frame.layers, frame.strands, frame.background)
        );
        assert_eq!(run.view.bar, frame.bar);
        assert!(frame.bar.is_some() && frame.layers.len() == 2);
        assert_eq!(frame.strands.width_px, STRAND_WIDTH_POINTS * ppp);
        assert_eq!(
            app.shown()
                .frame(2.0, [3.0, 4.0], "µm", &app.names)
                .background,
            Background::Checker {
                square_px: render::CHECKER_POINTS * 2.0,
                origin_px: [3.0, 4.0],
            }
        );
    }

    #[test]
    fn nested_surfaces_are_freed_only_once_none_are_current() {
        let (app, _dir) = compared_spheres("shown-no-nested");
        assert_eq!(nested_fills(&app), "free");
        assert!(wants(&app, Slot::Strands).is_none());

        let (mut app, _dir) = nested_pair("shown-nested", Vec3::new(1.0, 0.0, 0.0), 22.0);
        assert_eq!(nested_fills(&app), "show");
        let union = wants(&app, Slot::Mesh(LayerKey::Union)).expect("union");
        let intersection = wants(&app, Slot::Mesh(LayerKey::Intersection));
        assert!(intersection == Some(union), "one source for both layers");
        assert!(
            wants(&app, Slot::Scalars(LayerKey::Union)).is_some(),
            "owners"
        );
        assert!(wants(&app, Slot::Strands).is_some());

        app.look.view = ViewMode::Overlay;
        assert_eq!(nested_fills(&app), "keep", "kept for the way back");
        assert!(wants(&app, Slot::Mesh(LayerKey::Union)).is_none());
    }

    #[test]
    fn notes_and_captions_say_what_red_means_and_where() {
        let defaults = (DivergingScale::RedBlue, SequentialScale::Viridis);
        let note = |s: Selection, (d, q): (DivergingScale, SequentialScale)| s.note(d, q);
        let notes: Vec<_> = [
            Selection::Distance(Role::Wt),
            Selection::Thickness(ThicknessMode::Difference),
        ]
        .map(|s| note(s, defaults))
        .into();
        assert_eq!(notes[0], "Signed distance; red = {1} lies outside {2}.");
        assert!(
            note(Selection::Distance(Role::Ko), defaults).ends_with("red = {2} lies outside {1}.")
        );
        assert!(notes[1].starts_with("{1} minus {2} thickness at the closest {2} point"));
        assert!(notes[1].contains("red = {1} thicker"));
        assert!(notes[1].contains("original units; the scaled fit does not rescale it"));
        let thickness = note(Selection::Thickness(ThicknessMode::Ko), defaults);
        assert!(thickness.starts_with("Median thickness along inward rays"));
        assert!(thickness.contains("yellow = thicker"));
        assert!(thickness.contains("original units; the scaled fit does not rescale it"));

        for d in DivergingScale::ALL {
            for s in [
                Selection::Distance(Role::Ko),
                Selection::Thickness(ThicknessMode::Difference),
            ] {
                let n = note(s, (d, SequentialScale::Viridis));
                assert!(n.contains(&format!("{} = ", d.high_end_name())), "{n}");
            }
        }
        for q in SequentialScale::ALL {
            let n = note(
                Selection::Thickness(ThicknessMode::Wt),
                (DivergingScale::RedBlue, q),
            );
            assert!(
                n.contains(&format!("; {} = thicker", q.high_end_name())),
                "{n}"
            );
        }
        assert!(note(
            Selection::Distance(Role::Wt),
            (DivergingScale::PurpleOrange, SequentialScale::Viridis)
        )
        .contains("purple = {1} lies outside {2}"));

        let names = SurfaceNames::default();
        assert_eq!(
            names.fill(Selection::Distance(Role::Wt).caption()),
            "Distance — Surface 1 to Surface 2"
        );
        assert_eq!(
            names.fill(Selection::Distance(Role::Ko).caption()),
            "Distance — Surface 2 to Surface 1"
        );
        assert_eq!(
            names.fill(Selection::Thickness(ThicknessMode::Ko).caption()),
            "Thickness — Surface 2"
        );
        assert_eq!(
            names.fill(Selection::Thickness(ThicknessMode::Difference).caption()),
            "Thickness — Surface 1 − Surface 2"
        );
    }
}
