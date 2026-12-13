use super::colormap::{ContourSpacing, ThicknessMode};
use super::export::{ExportBackground, ExportSize};
use super::palette::{
    AutoOr, DivergingScale, Palette, SequentialScale, Settings, StripeAxis, SurfacePattern,
    UnitInterval,
};
use super::{Role, ViewMode};
use crate::nested::{default_max_gap, MAX_GAP_IN_WALLS};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::marker::PhantomData;

macro_rules! measurements {
    ($($name:ident),*) => {$(
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct $name(pub f32);

        impl From<$name> for f32 {
            fn from(measurement: $name) -> f32 {
                measurement.0
            }
        }
    )*};
}

measurements!(DefaultVoxel, Voxel, GlyphSpacing, WtExtent, DistanceRange);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WtWall(pub f64);

impl From<WtWall> for f32 {
    fn from(wall: WtWall) -> f32 {
        wall.0 as f32
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Size<B> {
    #[default]
    Auto,
    Times(f32, PhantomData<B>),
}

const AUTO: &str = "auto";

impl<B: Copy + Into<f32>> Size<B> {
    pub fn times(multiple: f32) -> Self {
        Size::Times(multiple, PhantomData)
    }

    pub fn relative(value: AutoOr<f32>, base: B) -> Self {
        let base: f32 = base.into();
        match value {
            AutoOr::Set(v) if base.is_finite() && base > 0.0 && v.is_finite() => {
                Size::times(v / base)
            }
            _ => Size::Auto,
        }
    }

    pub fn resolve(self, base: B, lo: f32, hi: f32) -> AutoOr<f32> {
        match self {
            Size::Auto => AutoOr::Auto,
            Size::Times(m, _) => AutoOr::Set((m * base.into()).clamp(lo, hi.max(lo))),
        }
    }

    pub fn length(self, base: B) -> AutoOr<f32> {
        match self {
            Size::Auto => AutoOr::Auto,
            Size::Times(m, _) => AutoOr::Set(m * base.into()),
        }
    }

    pub fn multiple(self) -> AutoOr<f32> {
        match self {
            Size::Auto => AutoOr::Auto,
            Size::Times(m, _) => AutoOr::Set(m),
        }
    }

    pub fn from_multiple(multiple: AutoOr<f32>) -> Self {
        match multiple {
            AutoOr::Auto => Size::Auto,
            AutoOr::Set(m) => Size::times(m),
        }
    }

    pub fn at_most(self, most: f32) -> Self {
        match self {
            Size::Auto => Size::Auto,
            Size::Times(m, _) => Size::times(m.min(most)),
        }
    }
}

impl<B> Serialize for Size<B> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Size::Auto => s.serialize_str(AUTO),
            Size::Times(m, _) => s.serialize_f32(*m),
        }
    }
}

impl<'de, B> Deserialize<'de> for Size<B> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match serde_json::Value::deserialize(d)? {
            serde_json::Value::String(s) if s == AUTO => Ok(Size::Auto),
            serde_json::Value::Number(n) => n
                .as_f64()
                .map(|v| v as f32)
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|m| Size::Times(m, PhantomData))
                .ok_or_else(|| serde::de::Error::custom("not a finite, non-negative multiple")),
            _ => Err(serde::de::Error::custom("not \"auto\" or a number")),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bases {
    pub voxel: Option<Voxel>,
    pub wt_wall: Option<WtWall>,
    pub wt_extent: Option<WtExtent>,
    pub built_glyph_spacing: Option<GlyphSpacing>,
    pub distance_extent: Option<DistanceRange>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeOption {
    GlyphSpacing,
    CrossSpacing,
    CrossSize,
    MaxGap,
    PatternSize,
}

impl SizeOption {
    pub const ALL: [SizeOption; 5] = [
        SizeOption::GlyphSpacing,
        SizeOption::CrossSpacing,
        SizeOption::CrossSize,
        SizeOption::MaxGap,
        SizeOption::PatternSize,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SizeOption::GlyphSpacing => "Glyph spacing",
            SizeOption::CrossSpacing => "Cross spacing",
            SizeOption::CrossSize => "Cross size",
            SizeOption::MaxGap => "Max gap",
            SizeOption::PatternSize => "Pattern size",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            SizeOption::GlyphSpacing => "glyph_spacing",
            SizeOption::CrossSpacing => "cross_spacing",
            SizeOption::CrossSize => "cross_size",
            SizeOption::MaxGap => "max_gap",
            SizeOption::PatternSize => "pattern_size",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sizes {
    pub glyph_spacing: AutoOr<f32>,
    pub cross_spacing: Size<Voxel>,
    pub cross_size: Size<GlyphSpacing>,
    pub max_gap: AutoOr<f32>,
    pub pattern_size: AutoOr<f32>,
}

const GLYPH_SPACING_VOXELS: f32 = 6.0;

const SPACING_RANGE_VOXELS: (f32, f32) = (1.0, 40.0);

const CROSS_SIZE_GLYPH_SPACINGS: f32 = 0.4;

const CROSS_SIZE_RANGE_GLYPH_SPACINGS: (f32, f32) = (0.1, 2.0);

const MAX_GAP_RANGE_WALLS: (f64, f64) = (0.5, MAX_GAP_IN_WALLS);

const PATTERN_SIZE_WT_EXTENTS: f32 = 0.1;

const PATTERN_SIZE_RANGE_WT_EXTENTS: (f32, f32) = (0.01, 1.0);

impl Sizes {
    pub fn set(&mut self, option: SizeOption, length: f32, bases: &Bases) {
        let length = AutoOr::Set(length);
        match option {
            SizeOption::GlyphSpacing => self.glyph_spacing = length,
            SizeOption::CrossSpacing => {
                if let Some(voxel) = bases.voxel {
                    self.cross_spacing = Size::relative(length, voxel);
                }
            }
            SizeOption::CrossSize => {
                if let Some(glyph) = self.crosses_glyph_spacing(bases) {
                    self.cross_size = Size::relative(length, GlyphSpacing(glyph));
                }
            }
            SizeOption::MaxGap => self.max_gap = length,
            SizeOption::PatternSize => self.pattern_size = length,
        }
    }

    pub fn range(&self, option: SizeOption, bases: &Bases) -> Option<(f32, f32)> {
        match option {
            SizeOption::GlyphSpacing | SizeOption::CrossSpacing => {
                multiples(bases.voxel?.0, SPACING_RANGE_VOXELS)
            }
            SizeOption::CrossSize => multiples(
                self.crosses_glyph_spacing(bases)?,
                CROSS_SIZE_RANGE_GLYPH_SPACINGS,
            ),
            SizeOption::MaxGap => {
                let wall = bases.wt_wall?.0;
                let (lo, hi) = MAX_GAP_RANGE_WALLS;
                measured(wall).then_some(((lo * wall) as f32, (hi * wall) as f32))
            }
            SizeOption::PatternSize => multiples(bases.wt_extent?.0, PATTERN_SIZE_RANGE_WT_EXTENTS),
        }
    }

    pub fn value(&self, option: SizeOption, bases: &Bases) -> Option<f32> {
        let (lo, hi) = self.range(option, bases)?;
        let length = self
            .length(option, bases)?
            .or(self.automatic(option, bases)?);
        Some(length.clamp(lo, hi))
    }

    pub fn length(&self, option: SizeOption, bases: &Bases) -> Option<AutoOr<f32>> {
        Some(match option {
            SizeOption::GlyphSpacing => self.glyph_spacing,
            SizeOption::CrossSpacing => self.cross_spacing.length(bases.voxel?),
            SizeOption::CrossSize => self
                .cross_size
                .length(GlyphSpacing(self.crosses_glyph_spacing(bases)?)),
            SizeOption::MaxGap => self.max_gap,
            SizeOption::PatternSize => self.pattern_size,
        })
    }

    fn automatic(&self, option: SizeOption, bases: &Bases) -> Option<f32> {
        Some(match option {
            SizeOption::GlyphSpacing => GLYPH_SPACING_VOXELS * bases.voxel?.0,
            SizeOption::CrossSpacing => self.crosses_glyph_spacing(bases)?,
            SizeOption::CrossSize => {
                CROSS_SIZE_GLYPH_SPACINGS * self.crosses_glyph_spacing(bases)?
            }
            SizeOption::MaxGap => default_max_gap(bases.wt_wall?.0),
            SizeOption::PatternSize => PATTERN_SIZE_WT_EXTENTS * bases.wt_extent?.0,
        })
    }

    fn crosses_glyph_spacing(&self, bases: &Bases) -> Option<f32> {
        match bases.built_glyph_spacing.filter(|built| measured(built.0)) {
            Some(built) => Some(built.0),
            None => self.value(SizeOption::GlyphSpacing, bases),
        }
    }
}

fn measured<T: Into<f64>>(base: T) -> bool {
    let base = base.into();
    base.is_finite() && base >= 0.0
}

fn multiples(base: f32, (lo, hi): (f32, f32)) -> Option<(f32, f32)> {
    measured(base).then_some((lo * base, hi * base))
}

const FAINT_OPACITY: f32 = 0.3;
const NEAR_SOLID_OPACITY: f32 = 0.8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayLook {
    pub wt_opacity: f32,
    pub ko_opacity: f32,
    pub show_wt: bool,
    pub show_ko: bool,
}

impl Default for OverlayLook {
    fn default() -> Self {
        OverlayLook {
            wt_opacity: FAINT_OPACITY,
            ko_opacity: NEAR_SOLID_OPACITY,
            show_wt: true,
            show_ko: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DistanceLook {
    pub show: Role,
    pub range: Size<DistanceRange>,
    pub spacing: Size<DistanceRange>,
    pub other_opacity: f32,
    pub locked: Option<[f32; 2]>,
}

impl Default for DistanceLook {
    fn default() -> Self {
        DistanceLook {
            show: Role::Wt,
            range: Size::Auto,
            spacing: Size::Auto,
            other_opacity: 0.0,
            locked: None,
        }
    }
}

const MIN_DISTANCE_RANGE: f32 = 1e-3;

impl DistanceLook {
    pub fn base(extent: f32) -> DistanceRange {
        DistanceRange(if extent > 0.0 {
            extent
        } else {
            MIN_DISTANCE_RANGE / 2.0
        })
    }

    pub fn in_units(&self, extent: f32) -> (AutoOr<f32>, ContourSpacing) {
        if let Some([range, spacing]) = self.locked {
            return (
                AutoOr::Set(range),
                ContourSpacing::from_length(AutoOr::Set(spacing)),
            );
        }
        let base = DistanceLook::base(extent);
        let range = self
            .range
            .resolve(base, 0.0, (2.0 * extent).max(MIN_DISTANCE_RANGE));
        let spacing = self.spacing.resolve(base, 0.0, f32::INFINITY);
        (range, ContourSpacing::from_length(spacing))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThicknessLook {
    pub mode: ThicknessMode,
    pub other_opacity: f32,
}

impl Default for ThicknessLook {
    fn default() -> Self {
        ThicknessLook {
            mode: ThicknessMode::Wt,
            other_opacity: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NestedMode {
    #[default]
    Solid,
    SeeThrough,
}

impl NestedMode {
    pub const ALL: [NestedMode; 2] = [NestedMode::Solid, NestedMode::SeeThrough];

    pub fn label(self) -> &'static str {
        match self {
            NestedMode::Solid => "Solid patchwork",
            NestedMode::SeeThrough => "See-through",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NestedLook {
    pub mode: NestedMode,
    pub union_opacity: f32,
    pub show_crosses: bool,
    pub outline: bool,
}

impl Default for NestedLook {
    fn default() -> Self {
        NestedLook {
            mode: NestedMode::Solid,
            union_opacity: 0.35,
            show_crosses: true,
            outline: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub view: ViewMode,
    pub overlay: OverlayLook,
    pub distance: DistanceLook,
    pub thickness: ThicknessLook,
    pub nested: NestedLook,
    pub palette: Palette,
    pub diverging: DivergingScale,
    pub sequential: SequentialScale,
    pub smooth_surfaces: bool,
    pub checkerboard: bool,
    pub surface_pattern: SurfacePattern,
    pub pattern_contrast: UnitInterval,
    pub stripe_axis: StripeAxis,
    pub show_gizmo: bool,
    pub export_gizmo: bool,
    pub export_markers: bool,
    pub export_scale_bar: bool,
    pub export_size: ExportSize,
    pub export_background: ExportBackground,
    pub sizes: Sizes,
}

impl Default for Look {
    fn default() -> Self {
        Look {
            view: ViewMode::default(),
            overlay: OverlayLook::default(),
            distance: DistanceLook::default(),
            thickness: ThicknessLook::default(),
            nested: NestedLook::default(),
            palette: Palette::default(),
            diverging: DivergingScale::RedBlue,
            sequential: SequentialScale::Viridis,
            smooth_surfaces: false,
            checkerboard: false,
            surface_pattern: SurfacePattern::None,
            pattern_contrast: Settings::default().pattern_contrast,
            stripe_axis: StripeAxis::WtPrincipalAxis,
            show_gizmo: true,
            export_gizmo: true,
            export_markers: true,
            export_scale_bar: true,
            export_size: ExportSize::default(),
            export_background: ExportBackground::default(),
            sizes: Sizes::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locked_distance_range_keeps_its_length_whatever_the_automatic_range() {
        let relative = DistanceLook {
            range: Size::times(0.5),
            ..DistanceLook::default()
        };
        let locked = DistanceLook {
            locked: Some([40.0, 8.0]),
            ..relative
        };
        for extent in [20.0, 200.0] {
            let (range, spacing) = relative.in_units(extent);
            assert_eq!(range, AutoOr::Set(0.5 * extent), "follows the pair");
            assert_eq!(spacing.length(), AutoOr::Auto);
            let (range, spacing) = locked.in_units(extent);
            assert_eq!(range, AutoOr::Set(40.0), "held at {extent}");
            assert_eq!(spacing.length(), AutoOr::Set(8.0));
        }
    }
    use crate::align::FitKind;
    use crate::app::export::PngSize;
    use crate::app::palette::{load_settings, save_settings, LineMode, Rgb};
    use crate::app::setups::{SceneState, Setup, UnnamedSetup};
    use crate::nested::{max_trace_arc, CURVE_ARC_PER_GAP};
    use crate::test_support::TempDir;

    fn every_option_changed() -> Look {
        Look {
            view: ViewMode::Distance,
            overlay: OverlayLook {
                wt_opacity: 0.3,
                ko_opacity: 0.8,
                show_wt: false,
                show_ko: false,
            },
            distance: DistanceLook {
                show: Role::Ko,
                range: Size::times(0.8),
                spacing: Size::times(0.1),
                other_opacity: 0.4,
                locked: None,
            },
            thickness: ThicknessLook {
                mode: ThicknessMode::Difference,
                other_opacity: 0.2,
            },
            nested: NestedLook {
                mode: NestedMode::SeeThrough,
                union_opacity: 0.6,
                show_crosses: false,
                outline: false,
            },
            palette: Palette {
                wt: Rgb([0x12, 0x34, 0x56]),
                ko: Rgb([0xAB, 0xCD, 0xEF]),
                overlap: Rgb([0x0F, 0x0F, 0x0F]),
                lines: LineMode::Fixed(Rgb([0xC8, 0xD8, 0x50])),
            },
            diverging: DivergingScale::Spectral,
            sequential: SequentialScale::Magma,
            smooth_surfaces: true,
            checkerboard: true,
            surface_pattern: SurfacePattern::Stripes,
            pattern_contrast: UnitInterval::new(0.7).unwrap(),
            stripe_axis: StripeAxis::Y,
            show_gizmo: false,
            export_gizmo: false,
            export_markers: false,
            export_scale_bar: false,
            export_size: ExportSize::Custom(PngSize::new(1234, 987).unwrap()),
            export_background: ExportBackground::White,
            sizes: Sizes {
                glyph_spacing: AutoOr::Set(3.0),
                cross_spacing: Size::times(3.0),
                cross_size: Size::times(0.5),
                max_gap: AutoOr::Set(2.0),
                pattern_size: AutoOr::Set(0.7),
            },
        }
    }

    fn looks_and_bases() -> Vec<(Look, Bases)> {
        let distance = every_option_changed();
        let nested = Look {
            view: ViewMode::Nested,
            distance: DistanceLook {
                range: Size::Auto,
                spacing: Size::Auto,
                ..distance.distance
            },
            ..distance
        };
        let bases =
            |voxel: f32, wall: f64, extent: f32, built: Option<f32>, range: Option<f32>| Bases {
                voxel: Some(Voxel(voxel)),
                wt_wall: Some(WtWall(wall)),
                wt_extent: Some(WtExtent(extent)),
                built_glyph_spacing: built.map(GlyphSpacing),
                distance_extent: range.map(DistanceRange),
            };
        vec![
            (distance, bases(0.5, 2.0, 40.0, None, Some(3.0))),
            (distance, bases(0.05, 0.3, 4.0, Some(0.4), Some(0.2))),
            (distance, bases(2.0, 10.0, 400.0, None, Some(1e-4))),
            (distance, bases(0.0, 0.0, 0.0, None, Some(0.0))),
            (distance, bases(f32::NAN, f64::NAN, f32::NAN, None, None)),
            (nested, bases(0.5, 2.0, 40.0, None, None)),
            (nested, bases(0.01, 7.0, 0.1, Some(0.06), None)),
        ]
    }

    type Drawn = (Look, [Option<f32>; 5], Option<(AutoOr<f32>, AutoOr<f32>)>);

    fn drawn(look: &Look, bases: &Bases) -> Drawn {
        let options = Look {
            distance: DistanceLook {
                range: Size::Auto,
                spacing: Size::Auto,
                ..look.distance
            },
            sizes: Sizes::default(),
            ..*look
        };
        let distance = bases.distance_extent.map(|extent| {
            let (range, spacing) = look.distance.in_units(extent.0);
            (range, spacing.length())
        });
        let sizes = SizeOption::ALL.map(|option| look.sizes.value(option, bases));
        (options, sizes, distance)
    }

    fn near(a: f32, b: f32) -> bool {
        a == b || (a - b).abs() <= 1e-6 * a.abs().max(b.abs())
    }

    fn near_length(a: AutoOr<f32>, b: AutoOr<f32>) -> bool {
        match (a, b) {
            (AutoOr::Set(a), AutoOr::Set(b)) => near(a, b),
            _ => a == b,
        }
    }

    fn drawn_alike(a: &Drawn, b: &Drawn) -> bool {
        let sizes = a.1.iter().zip(&b.1).all(|pair| match pair {
            (Some(a), Some(b)) => near(*a, *b),
            (a, b) => a == b,
        });
        let distance = match (a.2, b.2) {
            (Some(a), Some(b)) => near_length(a.0, b.0) && near_length(a.1, b.1),
            (a, b) => a == b,
        };
        a.0 == b.0 && sizes && distance
    }

    fn setup_of(look: &Look, bases: &Bases) -> Setup {
        let scene = SceneState {
            voxel: Size::Auto,
            fit: FitKind::Rigid,
            camera: None,
        };
        UnnamedSetup::new(look, bases, scene)
            .expect("the voxel and wall are measured")
            .named("Figure")
    }

    #[test]
    fn a_setup_brings_back_the_look_it_was_saved_from() {
        for (look, bases) in looks_and_bases() {
            let setup = setup_of(&look, &bases);
            let applied = setup.look(&Look::default(), &bases);
            let (want, got) = (drawn(&look, &bases), drawn(&applied, &bases));
            assert!(drawn_alike(&want, &got), "{bases:?}\n{want:?}\n{got:?}");
        }
    }

    #[test]
    fn a_setup_applied_over_its_own_look_changes_no_size() {
        for (look, bases) in looks_and_bases() {
            let applied = setup_of(&look, &bases).look(&look, &bases);
            assert_eq!(
                drawn(&applied, &bases).1,
                drawn(&look, &bases).1,
                "{bases:?}"
            );
        }
    }

    #[test]
    fn the_settings_file_brings_back_the_options_it_keeps() {
        let dir = TempDir::new("look");
        let path = dir.join("settings.json");
        let look = every_option_changed();
        for show_numbers in [false, true] {
            save_settings(&path, &Settings::new(&look, show_numbers)).unwrap();
            let loaded = load_settings(&path);
            let setups_only = Look::default();
            let kept = Look {
                view: setups_only.view,
                overlay: setups_only.overlay,
                distance: setups_only.distance,
                thickness: setups_only.thickness,
                nested: NestedLook {
                    mode: setups_only.nested.mode,
                    union_opacity: setups_only.nested.union_opacity,
                    ..look.nested
                },
                sizes: Sizes {
                    glyph_spacing: setups_only.sizes.glyph_spacing,
                    max_gap: setups_only.sizes.max_gap,
                    ..look.sizes
                },
                ..look
            };
            assert_eq!(loaded.look(), kept);
            assert_eq!(loaded.show_numbers, show_numbers);
        }
    }

    const BASES: [f32; 9] = [
        0.0,
        1e-6,
        0.37,
        1.0,
        6.0,
        1e30,
        -1.0,
        f32::NAN,
        f32::INFINITY,
    ];

    fn every_bases() -> impl Iterator<Item = Bases> {
        let maybe = || std::iter::once(None).chain(BASES.map(Some));
        maybe().flat_map(move |voxel| {
            maybe().flat_map(move |wall| {
                maybe().flat_map(move |extent| {
                    maybe().map(move |built| Bases {
                        voxel: voxel.map(Voxel),
                        wt_wall: wall.map(|w| WtWall(f64::from(w))),
                        wt_extent: extent.map(WtExtent),
                        built_glyph_spacing: built.map(GlyphSpacing),
                        distance_extent: None,
                    })
                })
            })
        })
    }

    fn sizes_all_set_to(raw: f32) -> Sizes {
        Sizes {
            glyph_spacing: AutoOr::Set(raw),
            cross_spacing: Size::times(raw),
            cross_size: Size::times(raw),
            max_gap: AutoOr::Set(raw),
            pattern_size: AutoOr::Set(raw),
        }
    }

    #[test]
    fn the_nested_sizes_start_from_their_bases_and_clamp() {
        let (voxel, wall) = (0.5_f32, 4.0_f64);
        let bases = Bases {
            voxel: Some(Voxel(voxel)),
            wt_wall: Some(WtWall(wall)),
            ..Bases::default()
        };
        let value = |sizes: &Sizes, option| sizes.value(option, &bases).unwrap();
        let auto = Sizes::default();
        let glyph = 6.0 * voxel;
        assert_eq!(value(&auto, SizeOption::GlyphSpacing), glyph);
        assert_eq!(
            value(&auto, SizeOption::CrossSpacing),
            glyph,
            "as the glyphs"
        );
        assert_eq!(value(&auto, SizeOption::CrossSize), 0.4 * glyph);
        assert_eq!(value(&auto, SizeOption::MaxGap), 3.0 * wall as f32);

        let set_to = |multiple: f32| Sizes {
            glyph_spacing: AutoOr::Set(multiple * voxel),
            cross_spacing: Size::times(multiple),
            cross_size: Size::times(multiple),
            max_gap: AutoOr::Set(multiple * wall as f32),
            ..Sizes::default()
        };
        let (huge, tiny) = (set_to(1e6), set_to(1e-6));
        assert_eq!(value(&huge, SizeOption::GlyphSpacing), 40.0 * voxel);
        assert_eq!(
            value(&tiny, SizeOption::GlyphSpacing),
            voxel,
            "a voxel at least"
        );
        assert_eq!(value(&huge, SizeOption::CrossSpacing), 40.0 * voxel);
        assert_eq!(value(&tiny, SizeOption::CrossSpacing), voxel);
        assert_eq!(value(&huge, SizeOption::CrossSize), 2.0 * (40.0 * voxel));
        assert_eq!(value(&tiny, SizeOption::CrossSize), 0.1 * voxel);
        assert_eq!(value(&huge, SizeOption::MaxGap), 10.0 * wall as f32);
        assert_eq!(value(&tiny, SizeOption::MaxGap), 0.5 * wall as f32);
    }

    #[test]
    fn max_gap_never_asks_for_a_curve_longer_than_traced() {
        for wall in [1e-3, 0.3, 1.0 / 3.0, 4.0, 7.0, 123.456, 1e4] {
            let bases = Bases {
                wt_wall: Some(WtWall(wall)),
                ..Bases::default()
            };
            let (_, top) = Sizes::default().range(SizeOption::MaxGap, &bases).unwrap();
            let longest = Sizes {
                max_gap: AutoOr::Set(f32::MAX),
                ..Sizes::default()
            }
            .value(SizeOption::MaxGap, &bases)
            .unwrap();
            assert_eq!(longest, top);
            assert!(
                CURVE_ARC_PER_GAP * top <= max_trace_arc(wall),
                "wall {wall}: max gap {top} wants curves to {}, traced to {}",
                CURVE_ARC_PER_GAP * top,
                max_trace_arc(wall)
            );
        }
    }

    #[test]
    fn every_value_lies_in_its_range_whatever_the_bases() {
        let raws = [0.0, 1e-6, 0.37, 6.0, 1e30].map(sizes_all_set_to);
        for bases in every_bases() {
            for sizes in std::iter::once(Sizes::default()).chain(raws) {
                for option in SizeOption::ALL {
                    match (sizes.range(option, &bases), sizes.value(option, &bases)) {
                        (Some((lo, hi)), Some(v)) => assert!(
                            lo <= v && v <= hi,
                            "{option:?} = {v} outside {lo}..={hi} at {bases:?}, {sizes:?}"
                        ),
                        (None, None) => {}
                        other => panic!("{option:?}: {other:?} at {bases:?}, {sizes:?}"),
                    }
                }
            }
        }
    }
}
