use super::camera::{OrbitCamera, RelativeView};
use super::colormap::ThicknessMode;
#[cfg(test)]
use super::export::PngSize;
use super::export::{ExportBackground, ExportSize};
use super::look::{
    Bases, DefaultVoxel, DistanceLook, DistanceRange, GlyphSpacing, Look, NestedLook, NestedMode,
    OverlayLook, Size, SizeOption, Sizes, ThicknessLook, Voxel, WtExtent, WtWall,
};
use super::palette::{
    write_atomically, AutoOr, DivergingScale, LineMode, Palette, Rgb, SequentialScale, StripeAxis,
    SurfacePattern, UnitInterval,
};
use super::setup_library::SaveOutcome;
use super::{CompareApp, Role, ViewMode};
use crate::align::FitKind;
use crate::grid::clamp_voxel;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use std::path::{Path, PathBuf};

fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned>(d: D) -> Result<Option<T>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).ok())
}

macro_rules! setup_struct {
    ($($(#[$doc:meta])* $field:ident: $ty:ty,)*) => {
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        pub struct Setup {
            pub name: String,
            $(
                $(#[$doc])*
                #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
                pub $field: Option<$ty>,
            )*
        }
    };
}

setup_struct! {
    wt: Rgb,
    ko: Rgb,
    overlap: Rgb,
    lines: LineMode,
    diverging: DivergingScale,
    sequential: SequentialScale,
    view: ViewMode,
    nested_mode: NestedMode,
    union_opacity: f32,
    wt_opacity: f32,
    ko_opacity: f32,
    show_wt: bool,
    show_ko: bool,
    distance_show: Role,
    distance_other_opacity: f32,
    thickness_mode: ThicknessMode,
    thickness_other_opacity: f32,
    smooth: bool,
    checker: bool,
    surface_pattern: SurfacePattern,
    pattern_contrast: f32,
    stripe_axis: StripeAxis,
    outline: bool,
    show_crosses: bool,
    #[serde(rename = "show_orientation")]
    show_gizmo: bool,
    #[serde(rename = "export_orientation")]
    export_gizmo: bool,
    export_markers: bool,
    export_scale_bar: bool,
    export_size: ExportSize,
    export_background: ExportBackground,
    voxel: Size<DefaultVoxel>,
    glyph_spacing: Size<Voxel>,
    cross_spacing: Size<Voxel>,
    max_gap: Size<WtWall>,
    cross_size: Size<GlyphSpacing>,
    pattern_size: Size<WtExtent>,
    distance_range: Size<DistanceRange>,
    contour_spacing: Size<DistanceRange>,
    fit: FitKind,
    camera: RelativeView,
}

const EXPORT_SIZE_BEFORE_IT_WAS_STORED: ExportSize = ExportSize::MatchView;
const EXPORT_BACKGROUND_BEFORE_IT_WAS_STORED: ExportBackground = ExportBackground::Dark;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub recompare: bool,
    pub rebuild_glyphs: bool,
}

#[derive(Clone, Debug)]
pub struct SetupUndo {
    pair: Option<[PathBuf; 2]>,
    name: String,
    look: Look,
    camera: OrbitCamera,
    fit: FitKind,
    voxel: AutoOr<f32>,
}

pub struct SceneState {
    pub voxel: Size<DefaultVoxel>,
    pub fit: FitKind,
    pub camera: Option<RelativeView>,
}

pub struct UnnamedSetup(Setup);

impl UnnamedSetup {
    pub fn new(look: &Look, bases: &Bases, scene: SceneState) -> Option<UnnamedSetup> {
        let voxel = bases.voxel?;
        let wall = bases.wt_wall?;
        let extent = bases.wt_extent.unwrap_or(WtExtent(0.0));
        let Look {
            view,
            overlay:
                OverlayLook {
                    wt_opacity,
                    ko_opacity,
                    show_wt,
                    show_ko,
                },
            distance,
            thickness:
                ThicknessLook {
                    mode: thickness_mode,
                    other_opacity: thickness_other_opacity,
                },
            nested:
                NestedLook {
                    mode: nested_mode,
                    union_opacity,
                    show_crosses,
                    outline,
                },
            palette:
                Palette {
                    wt,
                    ko,
                    overlap,
                    lines,
                },
            diverging,
            sequential,
            smooth_surfaces,
            checkerboard,
            surface_pattern,
            pattern_contrast,
            stripe_axis,
            show_gizmo,
            export_gizmo,
            export_markers,
            export_scale_bar,
            export_size,
            export_background,
            sizes:
                Sizes {
                    glyph_spacing,
                    cross_spacing,
                    cross_size,
                    max_gap,
                    pattern_size,
                },
        } = *look;
        let (distance_range, contour_spacing) = match bases.distance_extent {
            Some(extent) => {
                let (range, spacing) = distance.in_units(extent.0);
                let base = DistanceLook::base(extent.0);
                (
                    Size::relative(range, base),
                    Size::relative(spacing.length(), base),
                )
            }
            None => (Size::Auto, Size::Auto),
        };
        let DistanceLook {
            show: distance_show,
            range: _,
            spacing: _,
            other_opacity: distance_other_opacity,
            locked: _,
        } = distance;
        let SceneState {
            voxel: voxel_size,
            fit,
            camera,
        } = scene;
        Some(UnnamedSetup(Setup {
            name: String::new(),
            wt: Some(wt),
            ko: Some(ko),
            overlap: Some(overlap),
            lines: Some(lines),
            diverging: Some(diverging),
            sequential: Some(sequential),
            view: Some(view),
            nested_mode: Some(nested_mode),
            union_opacity: Some(union_opacity),
            wt_opacity: Some(wt_opacity),
            ko_opacity: Some(ko_opacity),
            show_wt: Some(show_wt),
            show_ko: Some(show_ko),
            distance_show: Some(distance_show),
            distance_other_opacity: Some(distance_other_opacity),
            thickness_mode: Some(thickness_mode),
            thickness_other_opacity: Some(thickness_other_opacity),
            smooth: Some(smooth_surfaces),
            checker: Some(checkerboard),
            surface_pattern: Some(surface_pattern),
            pattern_contrast: Some(pattern_contrast.get()),
            stripe_axis: Some(stripe_axis),
            outline: Some(outline),
            show_crosses: Some(show_crosses),
            show_gizmo: Some(show_gizmo),
            export_gizmo: Some(export_gizmo),
            export_markers: Some(export_markers),
            export_scale_bar: Some(export_scale_bar),
            export_size: Some(export_size),
            export_background: Some(export_background),
            voxel: Some(voxel_size),
            glyph_spacing: Some(Size::relative(glyph_spacing, voxel)),
            cross_spacing: Some(cross_spacing),
            max_gap: Some(Size::relative(max_gap, wall)),
            cross_size: Some(cross_size),
            pattern_size: Some(Size::relative(pattern_size, extent)),
            distance_range: Some(distance_range),
            contour_spacing: Some(contour_spacing),
            fit: Some(fit),
            camera,
        }))
    }

    #[cfg(test)]
    pub fn of(setup: Setup) -> UnnamedSetup {
        UnnamedSetup(setup)
    }

    pub fn named(self, name: &str) -> Setup {
        Setup {
            name: name.to_string(),
            ..self.0
        }
    }
}

impl Setup {
    pub fn look(&self, current: &Look, bases: &Bases) -> Look {
        let Setup {
            name: _,
            wt,
            ko,
            overlap,
            lines,
            diverging,
            sequential,
            view,
            nested_mode,
            union_opacity,
            wt_opacity,
            ko_opacity,
            show_wt,
            show_ko,
            distance_show,
            distance_other_opacity,
            thickness_mode,
            thickness_other_opacity,
            smooth,
            checker,
            surface_pattern,
            pattern_contrast,
            stripe_axis,
            outline,
            show_crosses,
            show_gizmo,
            export_gizmo,
            export_markers,
            export_scale_bar,
            export_size,
            export_background,
            voxel: _,
            glyph_spacing,
            cross_spacing,
            max_gap,
            cross_size,
            pattern_size,
            distance_range,
            contour_spacing,
            fit: _,
            camera: _,
        } = *self;
        let view = view.unwrap_or(current.view);
        let (range, spacing) = if view == ViewMode::Distance {
            let range = distance_range.unwrap_or(current.distance.range);
            let most = match range {
                Size::Auto => 1.0,
                Size::Times(m, _) => m.min(2.0),
            };
            let spacing = contour_spacing.map(|c| c.at_most(most));
            (range, spacing.unwrap_or(current.distance.spacing))
        } else {
            (Size::Auto, Size::Auto)
        };
        let sizes = &current.sizes;
        Look {
            view,
            overlay: OverlayLook {
                wt_opacity: unit(wt_opacity).unwrap_or(current.overlay.wt_opacity),
                ko_opacity: unit(ko_opacity).unwrap_or(current.overlay.ko_opacity),
                show_wt: show_wt.unwrap_or(current.overlay.show_wt),
                show_ko: show_ko.unwrap_or(current.overlay.show_ko),
            },
            distance: DistanceLook {
                show: distance_show.unwrap_or(current.distance.show),
                range,
                spacing,
                other_opacity: unit(distance_other_opacity)
                    .unwrap_or(current.distance.other_opacity),
                locked: current.distance.locked,
            },
            thickness: ThicknessLook {
                mode: thickness_mode.unwrap_or(current.thickness.mode),
                other_opacity: unit(thickness_other_opacity)
                    .unwrap_or(current.thickness.other_opacity),
            },
            nested: NestedLook {
                mode: nested_mode.unwrap_or(current.nested.mode),
                union_opacity: unit(union_opacity).unwrap_or(current.nested.union_opacity),
                show_crosses: show_crosses.unwrap_or(current.nested.show_crosses),
                outline: outline.unwrap_or(current.nested.outline),
            },
            palette: Palette {
                wt: wt.unwrap_or(current.palette.wt),
                ko: ko.unwrap_or(current.palette.ko),
                overlap: overlap.unwrap_or(current.palette.overlap),
                lines: lines.unwrap_or(current.palette.lines),
            },
            diverging: diverging.unwrap_or(current.diverging),
            sequential: sequential.unwrap_or(current.sequential),
            smooth_surfaces: smooth.unwrap_or(current.smooth_surfaces),
            checkerboard: checker.unwrap_or(current.checkerboard),
            surface_pattern: surface_pattern.unwrap_or(current.surface_pattern),
            pattern_contrast: pattern_contrast
                .and_then(UnitInterval::new)
                .unwrap_or(current.pattern_contrast),
            stripe_axis: stripe_axis.unwrap_or(current.stripe_axis),
            show_gizmo: show_gizmo.unwrap_or(current.show_gizmo),
            export_gizmo: export_gizmo.unwrap_or(current.export_gizmo),
            export_markers: export_markers.unwrap_or(current.export_markers),
            export_scale_bar: export_scale_bar.unwrap_or(current.export_scale_bar),
            export_size: export_size.unwrap_or(EXPORT_SIZE_BEFORE_IT_WAS_STORED),
            export_background: export_background.unwrap_or(EXPORT_BACKGROUND_BEFORE_IT_WAS_STORED),
            sizes: Sizes {
                glyph_spacing: scaled(
                    glyph_spacing,
                    bases.voxel,
                    SizeOption::GlyphSpacing,
                    sizes,
                    bases,
                )
                .unwrap_or(sizes.glyph_spacing),
                cross_spacing: cross_spacing.unwrap_or(sizes.cross_spacing),
                cross_size: cross_size.unwrap_or(sizes.cross_size),
                max_gap: scaled(max_gap, bases.wt_wall, SizeOption::MaxGap, sizes, bases)
                    .unwrap_or(sizes.max_gap),
                pattern_size: scaled(
                    pattern_size,
                    bases.wt_extent,
                    SizeOption::PatternSize,
                    sizes,
                    bases,
                )
                .unwrap_or(sizes.pattern_size),
            },
        }
    }
}

pub fn setups_path_beside(settings: &Path) -> PathBuf {
    settings.with_file_name("setups.json")
}

pub fn clean_name(name: &str) -> Option<String> {
    Some(name.trim().to_string()).filter(|n| !n.is_empty())
}

#[derive(Serialize)]
struct SetupsFile<'a> {
    setups: &'a [Setup],
}

#[cfg(test)]
pub fn load_setups(path: &Path) -> Vec<Setup> {
    load_setups_checked(path).setups
}

#[derive(Debug, Default)]
pub struct LoadedSetups {
    pub setups: Vec<Setup>,
    pub original_to_back_up: Option<Vec<u8>>,
}

pub fn load_setups_checked(path: &Path) -> LoadedSetups {
    let Ok(bytes) = std::fs::read(path) else {
        return LoadedSetups::default();
    };
    let parsed = parse_setups(&bytes);
    LoadedSetups {
        setups: parsed.setups,
        original_to_back_up: parsed.dropped_something.then_some(bytes),
    }
}

struct ParsedSetups {
    setups: Vec<Setup>,
    dropped_something: bool,
}

impl ParsedSetups {
    fn whole_file_dropped() -> Self {
        ParsedSetups {
            setups: Vec::new(),
            dropped_something: true,
        }
    }
}

fn parse_setups(bytes: &[u8]) -> ParsedSetups {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return ParsedSetups::whole_file_dropped();
    };
    let Ok(serde_json::Value::Object(mut file)) = serde_json::from_str(text) else {
        return ParsedSetups::whole_file_dropped();
    };
    let Some(serde_json::Value::Array(items)) = file.remove("setups") else {
        return ParsedSetups::whole_file_dropped();
    };
    let mut dropped_something = !file.is_empty();
    let mut setups: Vec<Setup> = Vec::with_capacity(items.len());
    for item in items {
        let keys = item.as_object().map(sorted_keys);
        let Ok(mut setup) = serde_json::from_value::<Setup>(item) else {
            dropped_something = true;
            continue;
        };
        let Some(name) = clean_name(&setup.name) else {
            dropped_something = true;
            continue;
        };
        if setups.iter().any(|s| s.name == name) {
            dropped_something = true;
            continue;
        }
        if lost_fields(keys.as_deref(), &setup) {
            dropped_something = true;
        }
        setup.name = name;
        setups.push(setup);
    }
    ParsedSetups {
        setups,
        dropped_something,
    }
}

fn lost_fields(keys_in_file: Option<&[String]>, setup: &Setup) -> bool {
    let kept = serde_json::to_value(setup).ok();
    let kept = kept.as_ref().and_then(|v| v.as_object()).map(sorted_keys);
    kept.as_deref() != keys_in_file
}

fn sorted_keys(map: &serde_json::Map<String, serde_json::Value>) -> Vec<String> {
    let mut keys: Vec<String> = map.keys().cloned().collect();
    keys.sort();
    keys
}

pub fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".bak");
    PathBuf::from(name)
}

pub fn save_setups(path: &Path, setups: &[Setup]) -> std::io::Result<()> {
    let json =
        serde_json::to_string_pretty(&SetupsFile { setups }).map_err(std::io::Error::other)?;
    write_atomically(path, json.as_bytes())
}

pub const RESULTS_UPDATING: &str =
    "Wait for the results to finish updating: sizes are measured on them";

pub const NEEDS_COMPARED_PAIR: &str =
    "Open both surfaces and wait for the comparison: sizes are scaled to the pair's \
     measurements";

const SIZE_REL_TOLERANCE: f32 = 1e-5;

fn equal_within_rounding(a: f32, b: f32) -> bool {
    (a - b).abs() <= SIZE_REL_TOLERANCE * a.abs().max(b.abs())
}

fn keep_current_if_rounding_equal(new: AutoOr<f32>, current: Option<f32>) -> AutoOr<f32> {
    match (new, current) {
        (AutoOr::Set(n), Some(c)) if equal_within_rounding(n, c) => AutoOr::Set(c),
        _ => new,
    }
}

fn scaled<B: Copy + Into<f32>>(
    size: Option<Size<B>>,
    base: Option<B>,
    option: SizeOption,
    current: &Sizes,
    bases: &Bases,
) -> Option<AutoOr<f32>> {
    let (lo, hi) = current.range(option, bases)?;
    let resolved = size?.resolve(base?, lo, hi);
    Some(keep_current_if_rounding_equal(
        resolved,
        current.value(option, bases),
    ))
}

fn unit(value: Option<f32>) -> Option<f32> {
    value.and_then(UnitInterval::new).map(UnitInterval::get)
}

impl CompareApp {
    pub fn setups_ready(&self) -> bool {
        self.chain.compared_pair().is_some()
    }

    pub fn capture_setup(&self) -> Option<UnnamedSetup> {
        if !self.setups_ready() {
            return None;
        }
        let default_voxel = DefaultVoxel(self.chain.wt_default_voxel()?);
        let camera = self
            .scene_bounds()
            .and_then(|(lo, hi)| self.camera.relative_to(lo, hi));
        let scene = SceneState {
            voxel: Size::relative(self.chain.voxel(), default_voxel),
            fit: self.chain.active(),
            camera,
        };
        UnnamedSetup::new(&self.look, &self.next_comparison_bases(), scene)
    }

    pub(super) fn apply_named_setup(&mut self, name: &str) -> Option<Changes> {
        if !self.setups_ready() {
            return None;
        }
        let setup = self.setups.get(name).cloned()?;
        self.setup_undo = Some(SetupUndo {
            pair: self.open_paths(),
            name: name.to_owned(),
            look: self.look,
            camera: self.camera,
            fit: self.chain.active(),
            voxel: self.chain.voxel_setting(),
        });
        let changes = self.apply_setup_values(&setup);
        self.setups
            .set_status(format!("Applied '{name}' (sizes scaled to this region)"));
        Some(changes)
    }

    pub(super) fn undoable_setup(&self) -> Option<&str> {
        let undo = self.setup_undo.as_ref()?;
        (undo.pair == self.open_paths()).then_some(undo.name.as_str())
    }

    pub(super) fn undo_setup_values(&mut self) -> Option<Changes> {
        self.undoable_setup()?;
        let undo = self.setup_undo.take()?;
        let voxel_before = self.chain.current_voxel();
        let glyph_spacing_before = self.size(SizeOption::GlyphSpacing);
        self.chain.restore_fit(undo.fit);
        self.chain.restore_voxel(undo.voxel);
        self.look = undo.look;
        self.camera = undo.camera;
        self.setups.set_status(format!(
            "Undid '{}': the view is as it was before",
            undo.name
        ));
        let recompare = self.chain.current_voxel() != voxel_before;
        Some(Changes {
            recompare,
            rebuild_glyphs: !recompare
                && self.size(SizeOption::GlyphSpacing) != glyph_spacing_before,
        })
    }

    fn apply_setup_values(&mut self, s: &Setup) -> Changes {
        self.apply_fit(s.fit);
        let voxel_before = self.chain.current_voxel();
        let glyph_spacing_before = self.size(SizeOption::GlyphSpacing);
        self.apply_voxel(s.voxel);
        self.look = s.look(&self.look, &self.next_comparison_bases());
        self.apply_camera(s.camera);
        let recompare = self.chain.current_voxel() != voxel_before;
        Changes {
            recompare,
            rebuild_glyphs: !recompare
                && self.size(SizeOption::GlyphSpacing) != glyph_spacing_before,
        }
    }

    fn apply_fit(&mut self, fit: Option<FitKind>) {
        let Some(fit) = fit else {
            return;
        };
        self.chain.restore_fit(fit);
    }

    fn apply_voxel(&mut self, size: Option<Size<DefaultVoxel>>) {
        let (Some(size), Some(default_voxel)) = (size, self.chain.wt_default_voxel()) else {
            return;
        };
        let voxel = match size {
            Size::Auto => AutoOr::Auto,
            Size::Times(m, _) => {
                let wanted = clamp_voxel(m * default_voxel, default_voxel);
                let current = self.chain.current_voxel();
                AutoOr::Set(
                    current
                        .filter(|v| equal_within_rounding(*v, wanted))
                        .unwrap_or(wanted),
                )
            }
        };
        self.chain.restore_voxel(voxel);
    }

    fn next_comparison_bases(&self) -> Bases {
        Bases {
            voxel: self.chain.current_voxel().map(Voxel),
            built_glyph_spacing: None,
            ..self.bases()
        }
    }

    fn apply_camera(&mut self, camera: Option<RelativeView>) {
        if let (Some(view), Some((lo, hi))) = (camera, self.scene_bounds()) {
            self.camera.set_relative(&view, lo, hi);
        }
    }

    pub fn setup_save_blocked(&self) -> Option<&'static str> {
        if !self.setups_ready() {
            Some(NEEDS_COMPARED_PAIR)
        } else if self.results_stale() {
            Some(RESULTS_UPDATING)
        } else {
            None
        }
    }

    fn current_setup(&self) -> Result<UnnamedSetup, &'static str> {
        if let Some(why) = self.setup_save_blocked() {
            return Err(why);
        }
        self.capture_setup().ok_or(NEEDS_COMPARED_PAIR)
    }

    pub fn save_setup_as(&mut self, name: &str) -> SaveOutcome {
        let current = self.current_setup();
        self.setups.save_as(name, current)
    }

    pub(super) fn save_new_setup(&mut self) -> SaveOutcome {
        let current = self.current_setup();
        self.setups.save_new(current)
    }

    pub fn request_setup_update(&mut self, name: &str) {
        let blocked = self.setup_save_blocked();
        self.setups.request_update(name, blocked);
    }

    pub fn answer_setup_confirm(&mut self, yes: bool) {
        let current = self.current_setup();
        self.setups.answer(yes, current);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "phenomesh-setups-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub(crate) fn full(name: &str) -> Setup {
        Setup {
            name: name.to_string(),
            wt: Some(Rgb([1, 2, 3])),
            ko: Some(Rgb([200, 100, 50])),
            overlap: Some(Rgb([9, 9, 9])),
            lines: Some(LineMode::Fixed(Rgb([0xC8, 0xD8, 0x50]))),
            diverging: Some(DivergingScale::BrownTeal),
            sequential: Some(SequentialScale::Magma),
            view: Some(ViewMode::Distance),
            nested_mode: Some(NestedMode::SeeThrough),
            union_opacity: Some(0.25),
            wt_opacity: Some(0.75),
            ko_opacity: Some(0.125),
            show_wt: Some(false),
            show_ko: Some(true),
            distance_show: Some(Role::Ko),
            distance_other_opacity: Some(0.5),
            thickness_mode: Some(ThicknessMode::Difference),
            thickness_other_opacity: Some(0.375),
            smooth: Some(true),
            checker: Some(true),
            surface_pattern: Some(SurfacePattern::Stripes),
            pattern_contrast: Some(0.625),
            stripe_axis: Some(StripeAxis::Z),
            outline: Some(false),
            show_crosses: Some(false),
            show_gizmo: Some(false),
            export_gizmo: Some(true),
            export_markers: None,
            export_scale_bar: None,
            export_size: Some(ExportSize::from_stored_pixels(
                PngSize::new(2400, 1350).unwrap(),
            )),
            export_background: Some(ExportBackground::White),
            voxel: Some(Size::times(1.5)),
            glyph_spacing: Some(Size::times(9.0)),
            cross_spacing: Some(Size::Auto),
            max_gap: Some(Size::times(4.0)),
            cross_size: Some(Size::times(0.5)),
            pattern_size: Some(Size::times(0.2)),
            distance_range: Some(Size::times(0.75)),
            contour_spacing: Some(Size::times(0.0)),
            fit: Some(FitKind::AsExported),
            camera: Some(RelativeView {
                yaw: 0.5,
                pitch: -0.25,
                distance: 3.5,
                pan: [0.125, -0.5, 0.0],
            }),
        }
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/app/testdata")
            .join(name)
    }

    #[test]
    fn setups_files_resave_byte_for_byte_as_f02f082_did() {
        let dir = TempDir::new();
        let path = dir.0.join("setups.json");
        for (input, resaved, damaged) in [
            ("setups-app.json", "setups-app.json", false),
            ("setups-damaged.json", "setups-damaged.resaved.json", true),
            (
                "setups-out-of-range.json",
                "setups-out-of-range.resaved.json",
                false,
            ),
            (
                "setups-hand-written.json",
                "setups-hand-written.resaved.json",
                false,
            ),
        ] {
            let loaded = load_setups_checked(&fixture(input));
            assert_eq!(loaded.original_to_back_up.is_some(), damaged, "{input}");
            save_setups(&path, &loaded.setups).unwrap();
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                std::fs::read_to_string(fixture(resaved)).unwrap(),
                "{input}"
            );
        }
    }

    #[test]
    fn setups_files_load_the_values_f02f082_loaded() {
        let full = Setup {
            name: "Full".into(),
            wt: Some(Rgb([1, 2, 3])),
            ko: Some(Rgb([200, 100, 50])),
            overlap: Some(Rgb([9, 9, 9])),
            lines: Some(LineMode::Fixed(Rgb([0xC8, 0xD8, 0x50]))),
            diverging: Some(DivergingScale::BrownTeal),
            sequential: Some(SequentialScale::Magma),
            view: Some(ViewMode::Distance),
            nested_mode: Some(NestedMode::SeeThrough),
            union_opacity: Some(0.25),
            wt_opacity: Some(0.75),
            ko_opacity: Some(0.1),
            show_wt: Some(false),
            show_ko: Some(true),
            distance_show: Some(Role::Ko),
            distance_other_opacity: Some(0.5),
            thickness_mode: Some(ThicknessMode::Difference),
            thickness_other_opacity: Some(0.333_333_34),
            smooth: Some(true),
            checker: Some(true),
            surface_pattern: Some(SurfacePattern::Stripes),
            pattern_contrast: Some(0.625),
            stripe_axis: Some(StripeAxis::WtPrincipalAxis),
            outline: Some(false),
            show_crosses: Some(false),
            show_gizmo: Some(false),
            export_gizmo: Some(true),
            export_markers: None,
            export_scale_bar: None,
            export_size: None,
            export_background: None,
            voxel: Some(Size::times(1.5)),
            glyph_spacing: Some(Size::times(9.0)),
            cross_spacing: Some(Size::Auto),
            max_gap: Some(Size::times(4.0)),
            cross_size: Some(Size::times(0.5)),
            pattern_size: Some(Size::times(0.2)),
            distance_range: Some(Size::times(0.75)),
            contour_spacing: Some(Size::times(0.0)),
            fit: Some(FitKind::AsExported),
            camera: Some(RelativeView {
                yaw: 0.5,
                pitch: -0.25,
                distance: 3.5,
                pan: [0.125, -0.5, 0.0],
            }),
        };
        let all_auto = Setup {
            name: "All auto".into(),
            view: Some(ViewMode::Nested),
            nested_mode: Some(NestedMode::Solid),
            union_opacity: Some(0.0),
            wt_opacity: Some(1.0),
            surface_pattern: Some(SurfacePattern::Checker),
            pattern_contrast: Some(0.0),
            stripe_axis: Some(StripeAxis::X),
            show_gizmo: Some(true),
            export_gizmo: Some(false),
            voxel: Some(Size::Auto),
            glyph_spacing: Some(Size::Auto),
            cross_spacing: Some(Size::Auto),
            max_gap: Some(Size::Auto),
            cross_size: Some(Size::Auto),
            pattern_size: Some(Size::Auto),
            distance_range: Some(Size::Auto),
            contour_spacing: Some(Size::Auto),
            fit: Some(FitKind::Rigid),
            ..Setup::default()
        };
        let partial = Setup {
            name: "Partial".into(),
            lines: Some(LineMode::ByAnimal),
            thickness_mode: Some(ThicknessMode::Ko),
            pattern_contrast: Some(1.0),
            stripe_axis: Some(StripeAxis::Z),
            voxel: Some(Size::times(0.333_333_34)),
            cross_spacing: Some(Size::times(2.0)),
            distance_range: Some(Size::Auto),
            contour_spacing: Some(Size::times(0.2)),
            fit: Some(FitKind::Scaled),
            ..Setup::default()
        };
        let bare = Setup {
            name: "Bare".into(),
            ..Setup::default()
        };
        assert_eq!(
            load_setups(&fixture("setups-app.json")),
            [full, all_auto, partial, bare]
        );

        assert_eq!(
            load_setups(&fixture("setups-damaged.json")),
            [
                Setup {
                    name: "Good".into(),
                    wt: Some(Rgb([17, 34, 51])),
                    stripe_axis: Some(StripeAxis::WtPrincipalAxis),
                    show_gizmo: Some(false),
                    voxel: Some(Size::times(2.0)),
                    fit: Some(FitKind::Scaled),
                    ..Setup::default()
                },
                Setup {
                    name: "Bad fields".into(),
                    ko: Some(Rgb([68, 85, 102])),
                    max_gap: Some(Size::Auto),
                    distance_range: Some(Size::Auto),
                    contour_spacing: Some(Size::times(0.0)),
                    ..Setup::default()
                },
                Setup {
                    name: "Trimmed".into(),
                    view: Some(ViewMode::Nested),
                    nested_mode: Some(NestedMode::Solid),
                    distance_other_opacity: Some(1.0),
                    thickness_other_opacity: Some(0.0),
                    pattern_contrast: Some(0.5),
                    pattern_size: Some(Size::times(0.125)),
                    ..Setup::default()
                },
            ]
        );

        assert_eq!(
            load_setups(&fixture("setups-out-of-range.json")),
            [Setup {
                name: "Loud".into(),
                union_opacity: Some(1.5),
                wt_opacity: Some(0.5),
                ko_opacity: Some(f32::INFINITY),
                pattern_contrast: Some(-0.25),
                ..Setup::default()
            }]
        );

        assert_eq!(
            load_setups(&fixture("setups-hand-written.json")),
            [Setup {
                name: "Plain".into(),
                union_opacity: Some(1.0),
                show_gizmo: Some(true),
                voxel: Some(Size::Auto),
                ..Setup::default()
            }]
        );
    }

    #[test]
    fn setups_saved_before_png_sizes_were_stored_apply_at_match_view_on_dark() {
        let current = Look {
            export_size: ExportSize::from_stored_pixels(PngSize::new(2400, 1350).unwrap()),
            export_background: ExportBackground::White,
            ..Look::default()
        };
        let setups = load_setups(&fixture("setups-app.json"));
        assert!(!setups.is_empty());
        for setup in setups {
            assert_eq!(setup.export_size, None, "{}", setup.name);
            assert_eq!(setup.export_background, None, "{}", setup.name);
            let look = setup.look(&current, &Bases::default());
            assert_eq!(look.export_size, ExportSize::MatchView, "{}", setup.name);
            assert_eq!(
                look.export_background,
                ExportBackground::Dark,
                "{}",
                setup.name
            );
        }
    }

    #[test]
    fn names_are_trimmed_and_not_empty() {
        assert_eq!(
            clean_name("  Striatum figure "),
            Some("Striatum figure".into())
        );
        assert_eq!(clean_name("   "), None);
        assert_eq!(clean_name(""), None);
        assert_eq!(
            setups_path_beside(Path::new("/x/phenomesh/settings.json")),
            PathBuf::from("/x/phenomesh/setups.json")
        );
    }

    #[test]
    fn setups_round_trip_through_a_file() {
        let dir = TempDir::new();
        let path = dir.0.join("cfg").join("setups.json");
        let setups = vec![
            full("Striatum figure"),
            full("Cortex"),
            Setup {
                name: "Bare".into(),
                ..Setup::default()
            },
        ];
        save_setups(&path, &setups).unwrap();
        assert_eq!(load_setups(&path), setups);
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["setups.json"], "no temporary file left");
        let text = std::fs::read_to_string(&path).unwrap();
        for key in [
            r#""cross_spacing": "auto""#,
            r#""fit": "as_exported""#,
            r#""view": "distance""#,
            r#""nested_mode": "see_through""#,
            r#""distance_show": "ko""#,
            r#""thickness_mode": "difference""#,
            r#""show_orientation": false"#,
            r#""export_orientation": true"#,
            r#""width": 2400"#,
            r#""height": 1350"#,
            r##""wt": "#010203""##,
        ] {
            assert!(text.contains(key), "{key} in {text}");
        }
        save_setups(&path, &[]).unwrap();
        assert!(load_setups(&path).is_empty());
        assert!(load_setups(&dir.0.join("absent.json")).is_empty());
        assert!(load_setups(&dir.0).is_empty(), "a directory");
    }

    #[test]
    fn a_corrupt_file_keeps_the_good_setups() {
        let dir = TempDir::new();
        let path = dir.0.join("setups.json");
        for text in ["{ not json", "", "[1, 2]", "42", r#"{"setups": 3}"#] {
            std::fs::write(&path, text).unwrap();
            assert!(load_setups(&path).is_empty(), "{text:?}");
        }
        std::fs::write(&path, [0xFF, 0xFE, 0x00]).unwrap();
        assert!(load_setups(&path).is_empty(), "binary");

        std::fs::write(
            &path,
            r##"{"setups": [
                {"name": "Good", "wt": "#112233", "voxel": 2.0, "fit": "scaled"},
                "not an object",
                {"wt": "#112233"},
                {"name": "   "},
                {"name": 7},
                {"name": "Bad fields", "wt": "purple", "voxel": -1, "glyph_spacing": "wide",
                 "max_gap": "auto", "fit": "sideways", "camera": {"yaw": 1},
                 "union_opacity": "half", "show_wt": "yes", "ko": "#445566",
                 "export_size": {"pixels": {"width": 5, "height": 99999}},
                 "future_key": [1, 2]},
                {"name": "Good", "wt": "#000000"}
            ]}"##,
        )
        .unwrap();
        let setups = load_setups(&path);
        let names: Vec<_> = setups.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            ["Good", "Bad fields"],
            "bad and repeated setups skipped"
        );
        let good = &setups[0];
        assert_eq!(good.wt, Some(Rgb([0x11, 0x22, 0x33])));
        assert_eq!(good.voxel, Some(Size::times(2.0)));
        assert_eq!(good.fit, Some(FitKind::Scaled));
        assert_eq!(good.ko, None, "missing");
        let bad = &setups[1];
        assert_eq!(bad.wt, None);
        assert_eq!(bad.voxel, None, "a negative multiple is bad");
        assert_eq!(bad.glyph_spacing, None);
        assert_eq!(bad.max_gap, Some(Size::Auto));
        assert_eq!(bad.fit, None);
        assert_eq!(bad.camera, None, "an incomplete camera");
        assert_eq!(bad.export_size, None, "a PNG size no GPU renders");
        assert_eq!(bad.union_opacity, None);
        assert_eq!(bad.show_wt, None);
        assert_eq!(bad.ko, Some(Rgb([0x44, 0x55, 0x66])), "good field kept");
        assert!(load_setups_checked(&path).original_to_back_up.is_some());
    }

    #[test]
    fn only_a_file_that_lost_something_counts_as_damaged() {
        let dir = TempDir::new();
        let path = dir.0.join("setups.json");
        save_setups(&path, &[full("A"), full("B")]).unwrap();
        let loaded = load_setups_checked(&path);
        assert_eq!(loaded.setups.len(), 2);
        assert!(
            loaded.original_to_back_up.is_none(),
            "a file the app wrote is intact"
        );
        assert!(load_setups_checked(&dir.0.join("absent.json"))
            .original_to_back_up
            .is_none());
        let damaged = [
            r#"{"setups": [{"name": "A", "voxel": -1}]}"#,
            r#"{"setups": [{"name": "A"}, {"name": "A"}]}"#,
            r#"{"setups": [{"name": "A", "future": 1}]}"#,
            r#"{"setups": [{"name": "A"}], "other": 2}"#,
            r#"{"setups": [3]}"#,
            "{ not json",
        ];
        for text in damaged {
            std::fs::write(&path, text).unwrap();
            let loaded = load_setups_checked(&path);
            assert_eq!(
                loaded.original_to_back_up.as_deref(),
                Some(text.as_bytes()),
                "{text}"
            );
        }
        std::fs::write(&path, r#"{"setups": [{"name": "A", "voxel": "auto"}]}"#).unwrap();
        assert!(load_setups_checked(&path).original_to_back_up.is_none());
        assert_eq!(
            backup_path(&path),
            dir.0.join("setups.json.bak"),
            "beside the file"
        );
    }
}
