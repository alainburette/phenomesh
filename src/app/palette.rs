use crate::app::export::{ExportBackground, ExportSize, MovieTurn};
use crate::app::look::{Look, NestedLook, Size, Sizes};
use crate::app::names::SurfaceNames;
use crate::app::recent::RecentPair;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub [u8; 3]);

impl Rgb {
    pub fn from_hex(s: &str) -> Option<Rgb> {
        let digits = s.strip_prefix('#').unwrap_or(s);
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).ok();
        Some(Rgb([byte(0)?, byte(2)?, byte(4)?]))
    }

    pub fn to_hex(&self) -> String {
        let [r, g, b] = self.0;
        format!("#{r:02X}{g:02X}{b:02X}")
    }

    pub fn linear(&self) -> [f32; 3] {
        self.0.map(|v| srgb_to_linear(v as f64) as f32)
    }
}

fn srgb_to_linear(byte: f64) -> f64 {
    let c = byte / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

impl Serialize for Rgb {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        Rgb::from_hex(&text).ok_or_else(|| serde::de::Error::custom("not a #RRGGBB colour"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineMode {
    ByAnimal,
    Fixed(Rgb),
}

const BY_ANIMAL: &str = "by_animal";

impl Serialize for LineMode {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            LineMode::ByAnimal => s.serialize_str(BY_ANIMAL),
            LineMode::Fixed(c) => s.serialize_str(&c.to_hex()),
        }
    }
}

impl<'de> Deserialize<'de> for LineMode {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        if text == BY_ANIMAL {
            Ok(LineMode::ByAnimal)
        } else {
            Rgb::from_hex(&text)
                .map(LineMode::Fixed)
                .ok_or_else(|| serde::de::Error::custom("not \"by_animal\" or a #RRGGBB colour"))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub wt: Rgb,
    pub ko: Rgb,
    pub overlap: Rgb,
    pub lines: LineMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Default,
    Figure6,
    ColourBlindSafe,
    Grayscale,
}

impl Preset {
    pub const ALL: [Preset; 4] = [
        Preset::Default,
        Preset::Figure6,
        Preset::ColourBlindSafe,
        Preset::Grayscale,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Preset::Default => "Default",
            Preset::Figure6 => "Figure 6",
            Preset::ColourBlindSafe => "Colour-blind safe",
            Preset::Grayscale => "Grayscale",
        }
    }

    pub fn palette(self) -> Palette {
        let p = |wt, ko, overlap, lines| Palette {
            wt: Rgb(wt),
            ko: Rgb(ko),
            overlap: Rgb(overlap),
            lines,
        };
        match self {
            Preset::Default => p(
                [0x00, 0x72, 0xB2],
                [0xE6, 0x9F, 0x00],
                [0xB0, 0xB0, 0xB0],
                LineMode::ByAnimal,
            ),
            Preset::Figure6 => p(
                [0x1F, 0x3F, 0xBF],
                [0x2F, 0xA8, 0x2F],
                [0x80, 0x80, 0x80],
                LineMode::Fixed(Rgb([0xC8, 0xD8, 0x50])),
            ),
            Preset::ColourBlindSafe => p(
                [0x00, 0x72, 0xB2],
                [0xD5, 0x5E, 0x00],
                [0x99, 0x99, 0x99],
                LineMode::ByAnimal,
            ),
            Preset::Grayscale => p(
                [0x30, 0x30, 0x30],
                [0xC0, 0xC0, 0xC0],
                [0x80, 0x80, 0x80],
                LineMode::Fixed(Rgb([0xFF, 0xFF, 0xFF])),
            ),
        }
    }
}

impl Default for Palette {
    fn default() -> Self {
        Preset::Default.palette()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteChoice {
    Preset(Preset),
    Custom,
}

impl PaletteChoice {
    pub fn label(self) -> &'static str {
        match self {
            PaletteChoice::Preset(preset) => preset.label(),
            PaletteChoice::Custom => "Custom",
        }
    }
}

pub fn matching_preset(p: &Palette) -> PaletteChoice {
    Preset::ALL
        .into_iter()
        .find(|preset| preset.palette() == *p)
        .map_or(PaletteChoice::Custom, PaletteChoice::Preset)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DivergingScale {
    RedBlue,
    PurpleOrange,
    PurpleGreen,
    BrownTeal,
    Spectral,
}

impl DivergingScale {
    pub const ALL: [DivergingScale; 5] = [
        DivergingScale::RedBlue,
        DivergingScale::PurpleOrange,
        DivergingScale::PurpleGreen,
        DivergingScale::BrownTeal,
        DivergingScale::Spectral,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DivergingScale::RedBlue => "Red–Blue",
            DivergingScale::PurpleOrange => "Purple–Orange",
            DivergingScale::PurpleGreen => "Purple–Green",
            DivergingScale::BrownTeal => "Brown–Teal",
            DivergingScale::Spectral => "Spectral (not uniform)",
        }
    }

    pub fn caveat(self) -> Option<&'static str> {
        match self {
            DivergingScale::Spectral => Some(
                "Equal steps change its colour unevenly, up to 5 times more in places, so some \
                 bands look like bigger differences than they are",
            ),
            _ => None,
        }
    }

    pub fn high_end_name(self) -> &'static str {
        match self {
            DivergingScale::RedBlue | DivergingScale::Spectral => "red",
            DivergingScale::PurpleOrange | DivergingScale::PurpleGreen => "purple",
            DivergingScale::BrownTeal => "brown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SequentialScale {
    Viridis,
    Cividis,
    Magma,
    Inferno,
    Plasma,
    Greys,
}

impl SequentialScale {
    pub const ALL: [SequentialScale; 6] = [
        SequentialScale::Viridis,
        SequentialScale::Cividis,
        SequentialScale::Magma,
        SequentialScale::Inferno,
        SequentialScale::Plasma,
        SequentialScale::Greys,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SequentialScale::Viridis => "Viridis",
            SequentialScale::Cividis => "Cividis",
            SequentialScale::Magma => "Magma",
            SequentialScale::Inferno => "Inferno",
            SequentialScale::Plasma => "Plasma",
            SequentialScale::Greys => "Greys",
        }
    }

    pub fn high_end_name(self) -> &'static str {
        match self {
            SequentialScale::Viridis | SequentialScale::Cividis | SequentialScale::Plasma => {
                "yellow"
            }
            SequentialScale::Magma | SequentialScale::Inferno => "pale yellow",
            SequentialScale::Greys => "black",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfacePattern {
    #[default]
    None,
    Checker,
    Stripes,
}

impl SurfacePattern {
    pub const ALL: [SurfacePattern; 3] = [
        SurfacePattern::None,
        SurfacePattern::Checker,
        SurfacePattern::Stripes,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SurfacePattern::None => "None",
            SurfacePattern::Checker => "Checker",
            SurfacePattern::Stripes => "Stripes",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StripeAxis {
    X,
    Y,
    Z,
    #[default]
    #[serde(rename = "long")]
    WtPrincipalAxis,
}

impl StripeAxis {
    pub const ALL: [StripeAxis; 4] = [
        StripeAxis::X,
        StripeAxis::Y,
        StripeAxis::Z,
        StripeAxis::WtPrincipalAxis,
    ];

    pub fn label(self) -> &'static str {
        match self {
            StripeAxis::X => "X",
            StripeAxis::Y => "Y",
            StripeAxis::Z => "Z",
            StripeAxis::WtPrincipalAxis => "Long axis",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "f32", into = "f32")]
pub struct UnitInterval(f32);

impl UnitInterval {
    pub fn new(value: f32) -> Option<UnitInterval> {
        (0.0..=1.0).contains(&value).then_some(UnitInterval(value))
    }

    pub fn get(self) -> f32 {
        self.0
    }
}

impl TryFrom<f32> for UnitInterval {
    type Error = &'static str;

    fn try_from(value: f32) -> Result<Self, Self::Error> {
        UnitInterval::new(value).ok_or("not between 0 and 1")
    }
}

impl From<UnitInterval> for f32 {
    fn from(value: UnitInterval) -> f32 {
        value.0
    }
}

pub const DEFAULT_PATTERN_CONTRAST: f32 = 0.35;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum AutoOr<T> {
    #[default]
    Auto,
    Set(T),
}

impl<T: Copy> AutoOr<T> {
    pub fn or(self, auto: T) -> T {
        self.user().unwrap_or(auto)
    }

    pub fn user(self) -> Option<T> {
        match self {
            AutoOr::Auto => None,
            AutoOr::Set(value) => Some(value),
        }
    }

    pub fn is_set(self) -> bool {
        matches!(self, AutoOr::Set(_))
    }
}

impl<T: Serialize> Serialize for AutoOr<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            AutoOr::Auto => s.serialize_none(),
            AutoOr::Set(value) => s.serialize_some(value),
        }
    }
}

impl<'de> Deserialize<'de> for AutoOr<f32> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match Option::<f32>::deserialize(d)? {
            None => Ok(AutoOr::Auto),
            Some(v) if v.is_finite() && v > 0.0 => Ok(AutoOr::Set(v)),
            Some(_) => Err(serde::de::Error::custom("not a positive length")),
        }
    }
}

pub fn delta_e76(a: Rgb, b: Rgb) -> f64 {
    let (a, b) = (cie_lab_d65(a), cie_lab_d65(b));
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

const SRGB_TO_XYZ: [[f64; 3]; 3] = [
    [0.412_456_4, 0.357_576_1, 0.180_437_5],
    [0.212_672_9, 0.715_152_2, 0.072_175_0],
    [0.019_333_9, 0.119_192_0, 0.950_304_1],
];
const D65_WHITE: [f64; 3] = [0.950_47, 1.0, 1.088_83];

fn cie_lab_d65(c: Rgb) -> [f64; 3] {
    let [r, g, b] = c.0.map(|v| srgb_to_linear(v as f64));
    let xyz = SRGB_TO_XYZ.map(|row| row[0] * r + row[1] * g + row[2] * b);
    let f = |t: f64| {
        const DELTA: f64 = 6.0 / 29.0;
        if t > DELTA.powi(3) {
            t.cbrt()
        } else {
            t / (3.0 * DELTA * DELTA) + 4.0 / 29.0
        }
    };
    let [fx, fy, fz] = [0, 1, 2].map(|k| f(xyz[k] / D65_WHITE[k]));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

pub const MIN_DISTINCT_DELTA_E76: f64 = 20.0;

pub fn too_similar(a: Rgb, b: Rgb) -> bool {
    delta_e76(a, b) < MIN_DISTINCT_DELTA_E76
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub wt: Rgb,
    pub ko: Rgb,
    pub overlap: Rgb,
    pub lines: LineMode,
    pub diverging: DivergingScale,
    pub sequential: SequentialScale,
    pub cross_size_in_glyph_spacings: AutoOr<f32>,
    pub cross_spacing_in_voxels: AutoOr<f32>,
    pub show_crosses: bool,
    pub outline: bool,
    pub checker: bool,
    pub smooth: bool,
    pub surface_pattern: SurfacePattern,
    pub pattern_size: AutoOr<f32>,
    pub pattern_contrast: UnitInterval,
    pub stripe_axis: StripeAxis,
    #[serde(rename = "show_orientation")]
    pub show_gizmo: bool,
    #[serde(rename = "export_orientation")]
    pub export_gizmo: bool,
    #[serde(skip_serializing_if = "is_true")]
    pub export_markers: bool,
    #[serde(skip_serializing_if = "is_true")]
    pub export_scale_bar: bool,
    pub show_numbers: bool,
    pub export_size: ExportSize,
    #[serde(skip_serializing_if = "is_dark")]
    pub export_background: ExportBackground,
    #[serde(skip_serializing_if = "SurfaceNames::is_default")]
    pub surface_names: SurfaceNames,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recent_pairs: Vec<RecentPair>,
    #[serde(skip_serializing_if = "MovieTurn::is_default")]
    pub movie_turn: MovieTurn,
}

impl Default for Settings {
    fn default() -> Self {
        let p = Palette::default();
        Settings {
            wt: p.wt,
            ko: p.ko,
            overlap: p.overlap,
            lines: p.lines,
            diverging: DivergingScale::RedBlue,
            sequential: SequentialScale::Viridis,
            cross_size_in_glyph_spacings: AutoOr::Auto,
            cross_spacing_in_voxels: AutoOr::Auto,
            show_crosses: true,
            outline: true,
            checker: false,
            smooth: false,
            surface_pattern: SurfacePattern::None,
            pattern_size: AutoOr::Auto,
            pattern_contrast: UnitInterval(DEFAULT_PATTERN_CONTRAST),
            stripe_axis: StripeAxis::WtPrincipalAxis,
            show_gizmo: true,
            export_gizmo: true,
            export_markers: true,
            export_scale_bar: true,
            show_numbers: true,
            export_size: ExportSize::default(),
            export_background: ExportBackground::Dark,
            surface_names: SurfaceNames::default(),
            recent_pairs: Vec::new(),
            movie_turn: MovieTurn::default(),
        }
    }
}

impl Settings {
    pub fn new(look: &Look, show_numbers: bool) -> Settings {
        let Look {
            view: _,
            overlay: _,
            distance: _,
            thickness: _,
            nested:
                NestedLook {
                    mode: _,
                    union_opacity: _,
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
                    glyph_spacing: _,
                    cross_spacing,
                    cross_size,
                    max_gap: _,
                    pattern_size,
                },
        } = *look;
        Settings {
            wt,
            ko,
            overlap,
            lines,
            diverging,
            sequential,
            cross_size_in_glyph_spacings: cross_size.multiple(),
            cross_spacing_in_voxels: cross_spacing.multiple(),
            show_crosses,
            outline,
            checker: checkerboard,
            smooth: smooth_surfaces,
            surface_pattern,
            pattern_size,
            pattern_contrast,
            stripe_axis,
            show_gizmo,
            export_gizmo,
            export_markers,
            export_scale_bar,
            show_numbers,
            export_size,
            export_background,
            surface_names: SurfaceNames::default(),
            recent_pairs: Vec::new(),
            movie_turn: MovieTurn::default(),
        }
    }

    pub fn look(&self) -> Look {
        let Settings {
            wt,
            ko,
            overlap,
            lines,
            diverging,
            sequential,
            cross_size_in_glyph_spacings,
            cross_spacing_in_voxels,
            show_crosses,
            outline,
            checker,
            smooth,
            surface_pattern,
            pattern_size,
            pattern_contrast,
            stripe_axis,
            show_gizmo,
            export_gizmo,
            export_markers,
            export_scale_bar,
            show_numbers: _,
            export_size,
            export_background,
            surface_names: _,
            recent_pairs: _,
            movie_turn: _,
        } = *self;
        let setups_only = Look::default();
        Look {
            view: setups_only.view,
            overlay: setups_only.overlay,
            distance: setups_only.distance,
            thickness: setups_only.thickness,
            nested: NestedLook {
                mode: setups_only.nested.mode,
                union_opacity: setups_only.nested.union_opacity,
                show_crosses,
                outline,
            },
            palette: Palette {
                wt,
                ko,
                overlap,
                lines,
            },
            diverging,
            sequential,
            smooth_surfaces: smooth,
            checkerboard: checker,
            surface_pattern,
            pattern_contrast,
            stripe_axis,
            show_gizmo,
            export_gizmo,
            export_markers,
            export_scale_bar,
            export_size,
            export_background,
            sizes: Sizes {
                glyph_spacing: setups_only.sizes.glyph_spacing,
                cross_spacing: Size::from_multiple(cross_spacing_in_voxels),
                cross_size: Size::from_multiple(cross_size_in_glyph_spacings),
                max_gap: setups_only.sizes.max_gap,
                pattern_size,
            },
        }
    }

    pub fn palette(&self) -> Palette {
        Palette {
            wt: self.wt,
            ko: self.ko,
            overlap: self.overlap,
            lines: self.lines,
        }
    }

    pub fn set_palette(&mut self, p: Palette) {
        self.wt = p.wt;
        self.ko = p.ko;
        self.overlap = p.overlap;
        self.lines = p.lines;
    }
}

pub fn settings_path() -> Option<PathBuf> {
    settings_path_from(
        std::env::var_os("XDG_CONFIG_HOME"),
        windows_var("APPDATA"),
        std::env::var_os("HOME"),
    )
}

/// A folder Windows names for each user, such as `APPDATA`. Other systems may carry a variable of
/// the same name for another purpose, so it is read on Windows only.
pub fn windows_var(name: &str) -> Option<std::ffi::OsString> {
    if cfg!(windows) {
        std::env::var_os(name)
    } else {
        None
    }
}

/// An empty or relative `XDG_CONFIG_HOME` is ignored, as the XDG specification says. On Windows
/// `appdata` comes before `home`, which only some programs set there.
pub fn settings_path_from(
    xdg_config_home: Option<std::ffi::OsString>,
    appdata: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let base = user_folder([xdg_config_home, appdata], home, &[".config"])?;
    Some(base.join("phenomesh").join("settings.json"))
}

/// The first of `named` that is an absolute path, else `under_home` inside `home`.
pub fn user_folder(
    named: [Option<std::ffi::OsString>; 2],
    home: Option<std::ffi::OsString>,
    under_home: &[&str],
) -> Option<PathBuf> {
    named
        .into_iter()
        .flatten()
        .map(PathBuf::from)
        .find(|p| p.is_absolute())
        .or_else(|| {
            let home = PathBuf::from(home.filter(|h| !h.is_empty())?);
            Some(under_home.iter().fold(home, |dir, part| dir.join(part)))
        })
}

const PRE_RENAME_DIR: &str = "compare-objects";

pub fn adopt_pre_rename_config(settings: &Path) -> std::io::Result<()> {
    let Some(dir) = settings.parent() else {
        return Ok(());
    };
    let Some(old) = dir.parent().map(|base| base.join(PRE_RENAME_DIR)) else {
        return Ok(());
    };
    if dir.exists() || !old.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    for new in [
        settings.to_path_buf(),
        crate::app::setups::setups_path_beside(settings),
    ] {
        let from = old.join(new.file_name().unwrap_or_default());
        if from.is_file() {
            std::fs::copy(&from, &new)?;
        }
    }
    Ok(())
}

fn is_true(value: &bool) -> bool {
    *value
}

fn is_dark(background: &ExportBackground) -> bool {
    *background == ExportBackground::Dark
}

pub fn load_settings(path: &Path) -> Settings {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Settings::default();
    };
    let Ok(serde_json::Value::Object(mut fields)) = serde_json::from_str(&text) else {
        return Settings::default();
    };
    fields.retain(|key, value| {
        let alone = serde_json::Map::from_iter([(key.clone(), value.clone())]);
        serde_json::from_value::<Settings>(serde_json::Value::Object(alone)).is_ok()
    });
    serde_json::from_value(serde_json::Value::Object(fields)).unwrap_or_default()
}

fn temp_path(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut temp = path.as_os_str().to_owned();
    temp.push(format!(
        ".{}.{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    PathBuf::from(temp)
}

pub fn save_settings(path: &Path, settings: &Settings) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(settings).map_err(std::io::Error::other)?;
    write_atomically(path, json.as_bytes())
}

pub(crate) fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let temp = temp_path(path);
    let written = write_synced(&temp, bytes).and_then(|()| std::fs::rename(&temp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::export::PngSize;
    use crate::test_support::TempDir;

    fn hex(s: &str) -> Rgb {
        Rgb::from_hex(s).unwrap()
    }

    #[test]
    fn presets_have_the_spec_values() {
        let rows = [
            (
                Preset::Default,
                "#0072B2",
                "#E69F00",
                "#B0B0B0",
                LineMode::ByAnimal,
            ),
            (
                Preset::Figure6,
                "#1F3FBF",
                "#2FA82F",
                "#808080",
                LineMode::Fixed(hex("#C8D850")),
            ),
            (
                Preset::ColourBlindSafe,
                "#0072B2",
                "#D55E00",
                "#999999",
                LineMode::ByAnimal,
            ),
            (
                Preset::Grayscale,
                "#303030",
                "#C0C0C0",
                "#808080",
                LineMode::Fixed(hex("#FFFFFF")),
            ),
        ];
        for (preset, wt, ko, overlap, lines) in rows {
            let p = preset.palette();
            assert_eq!(p.wt.to_hex(), wt, "{preset:?}");
            assert_eq!(p.ko.to_hex(), ko, "{preset:?}");
            assert_eq!(p.overlap.to_hex(), overlap, "{preset:?}");
            assert_eq!(p.lines, lines, "{preset:?}");
        }
        assert_eq!(
            Preset::ALL.map(Preset::label),
            ["Default", "Figure 6", "Colour-blind safe", "Grayscale"]
        );
        assert_eq!(Palette::default(), Preset::Default.palette());
    }

    #[test]
    fn editing_makes_custom() {
        let mut p = Preset::Default.palette();
        assert_eq!(matching_preset(&p), PaletteChoice::Preset(Preset::Default));
        p.ko = Rgb([1, 2, 3]);
        assert_eq!(matching_preset(&p), PaletteChoice::Custom);
        for preset in Preset::ALL {
            assert_eq!(
                matching_preset(&preset.palette()),
                PaletteChoice::Preset(preset)
            );
        }
        let mut p = Preset::Figure6.palette();
        p.lines = LineMode::ByAnimal;
        assert_eq!(matching_preset(&p), PaletteChoice::Custom);
    }

    #[test]
    fn hex_round_trips_and_rejects_garbage() {
        assert_eq!(Rgb::from_hex("#0072b2"), Some(Rgb([0, 0x72, 0xB2])));
        assert_eq!(Rgb::from_hex("0072B2"), Some(Rgb([0, 0x72, 0xB2])));
        assert_eq!(Rgb([0, 0x72, 0xB2]).to_hex(), "#0072B2");
        for bad in [
            "#12345", "zz", "", "#", "#1234567", "#GGGGGG", "#12 456", "#+12345",
        ] {
            assert_eq!(Rgb::from_hex(bad), None, "{bad:?}");
        }
        for v in [[0, 0, 0], [255, 255, 255], [1, 20, 133]] {
            assert_eq!(Rgb::from_hex(&Rgb(v).to_hex()), Some(Rgb(v)));
        }
        assert_eq!(Rgb([0, 0, 0]).linear(), [0.0; 3]);
        assert_eq!(Rgb([255, 255, 255]).linear(), [1.0; 3]);
        let g = Rgb([128, 128, 128]).linear()[0];
        assert!((g - 0.2158).abs() < 1e-3, "{g}");
    }

    #[test]
    fn delta_e_flags_near_colours() {
        assert!(too_similar(Rgb([0, 114, 178]), Rgb([5, 118, 180])));
        assert!(!too_similar(Rgb([0, 114, 178]), Rgb([230, 159, 0])));
        let w = delta_e76(Rgb([255, 255, 255]), Rgb([0, 0, 0]));
        assert!((w - 100.0).abs() < 0.01, "{w}");
        assert_eq!(delta_e76(Rgb([9, 99, 200]), Rgb([9, 99, 200])), 0.0);
        let rg = delta_e76(Rgb([255, 0, 0]), Rgb([0, 255, 0]));
        assert!((rg - 170.6).abs() < 1.0, "{rg}");
        for preset in Preset::ALL {
            let p = preset.palette();
            assert!(!too_similar(p.wt, p.ko), "{preset:?}");
        }
    }

    #[test]
    fn scale_names_and_labels_are_filled_in() {
        assert_eq!(DivergingScale::RedBlue.high_end_name(), "red");
        assert_eq!(DivergingScale::PurpleOrange.high_end_name(), "purple");
        assert_eq!(DivergingScale::ALL.len(), 5);
        assert_eq!(SequentialScale::ALL.len(), 6);
        for s in DivergingScale::ALL {
            assert!(!s.label().is_empty() && !s.high_end_name().is_empty());
        }
        for s in SequentialScale::ALL {
            assert!(!s.label().is_empty() && !s.high_end_name().is_empty());
        }
    }

    #[test]
    fn settings_path_prefers_xdg_then_home() {
        use std::ffi::OsString;
        let os = |s: &str| Some(OsString::from(s));
        assert_eq!(
            settings_path_from(os("/x/cfg"), None, os("/home/u")),
            Some(PathBuf::from("/x/cfg/phenomesh/settings.json"))
        );
        assert_eq!(
            settings_path_from(None, None, os("/home/u")),
            Some(PathBuf::from("/home/u/.config/phenomesh/settings.json"))
        );
        assert_eq!(
            settings_path_from(os(""), None, os("/home/u")),
            Some(PathBuf::from("/home/u/.config/phenomesh/settings.json"))
        );
        assert_eq!(
            settings_path_from(os("rel/cfg"), None, os("/home/u")),
            Some(PathBuf::from("/home/u/.config/phenomesh/settings.json"))
        );
        assert_eq!(settings_path_from(None, None, None), None);
        assert_eq!(settings_path_from(os(""), None, os("")), None);
    }

    #[test]
    fn on_windows_the_settings_go_in_appdata_even_when_home_is_set() {
        use std::ffi::OsString;
        let os = |s: &str| Some(OsString::from(s));
        assert_eq!(
            settings_path_from(None, os("/users/u/roaming"), None),
            Some(PathBuf::from("/users/u/roaming/phenomesh/settings.json"))
        );
        assert_eq!(
            settings_path_from(None, os("/users/u/roaming"), os("/c/users/u")),
            Some(PathBuf::from("/users/u/roaming/phenomesh/settings.json")),
            "a shell that sets HOME must not move the settings"
        );
        assert_eq!(
            settings_path_from(os("/x/cfg"), os("/users/u/roaming"), None),
            Some(PathBuf::from("/x/cfg/phenomesh/settings.json")),
            "XDG_CONFIG_HOME still comes first"
        );
        assert_eq!(
            settings_path_from(None, os("roaming"), os("/c/users/u")),
            Some(PathBuf::from("/c/users/u/.config/phenomesh/settings.json")),
            "a relative folder is ignored"
        );
        assert_eq!(
            windows_var("PATH").is_some(),
            cfg!(windows),
            "the Windows folders are read on Windows only"
        );
    }

    #[test]
    fn pre_rename_config_is_copied_once() {
        let base = TempDir::new("palette");
        let old = base.join("compare-objects");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("settings.json"), "{\"smooth\": true}").unwrap();
        std::fs::write(old.join("setups.json"), "[]").unwrap();
        let settings = base.join("phenomesh").join("settings.json");

        adopt_pre_rename_config(&settings).unwrap();
        assert!(load_settings(&settings).smooth);
        assert_eq!(
            std::fs::read_to_string(base.join("phenomesh/setups.json")).unwrap(),
            "[]"
        );
        assert!(old.join("settings.json").is_file(), "old folder kept");

        std::fs::write(old.join("settings.json"), "{\"smooth\": false}").unwrap();
        adopt_pre_rename_config(&settings).unwrap();
        assert!(
            load_settings(&settings).smooth,
            "copied only while the new folder is missing"
        );

        let fresh = TempDir::new("palette");
        let settings = fresh.join("phenomesh").join("settings.json");
        adopt_pre_rename_config(&settings).unwrap();
        assert!(
            !settings.parent().unwrap().exists(),
            "nothing to adopt, nothing created"
        );
    }

    #[test]
    fn settings_survive_bad_fields() {
        let dir = TempDir::new("palette");
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r##"{
                "wt": "nonsense",
                "ko": "#112233",
                "checker": "yes",
                "outline": "yes",
                "smooth": true,
                "lines": "#abcdef",
                "diverging": "no_such_scale",
                "sequential": "magma",
                "cross_size_in_glyph_spacings": 1.5,
                "cross_spacing_in_voxels": "wide",
                "future_key": [1, 2, 3]
            }"##,
        )
        .unwrap();
        let s = load_settings(&path);
        let d = Settings::default();
        assert_eq!(s.wt, d.wt, "bad colour falls back");
        assert_eq!(s.ko, Rgb([0x11, 0x22, 0x33]), "good colour kept");
        assert!(
            !s.checker && s.outline,
            "wrong-typed bools take their defaults"
        );
        assert!(s.smooth, "good bool kept");
        assert_eq!(s.lines, LineMode::Fixed(Rgb([0xAB, 0xCD, 0xEF])));
        assert_eq!(s.diverging, DivergingScale::RedBlue, "unknown scale");
        assert_eq!(s.sequential, SequentialScale::Magma);
        assert_eq!(s.cross_size_in_glyph_spacings, AutoOr::Set(1.5));
        assert_eq!(s.cross_spacing_in_voxels, AutoOr::Auto);
        assert_eq!(s.overlap, d.overlap, "missing field");
        assert!(s.show_crosses, "missing field takes its default (true)");

        std::fs::write(
            &path,
            r#"{"cross_size_in_glyph_spacings": -3, "cross_spacing_in_voxels": null}"#,
        )
        .unwrap();
        let s = load_settings(&path);
        assert_eq!(
            (s.cross_size_in_glyph_spacings, s.cross_spacing_in_voxels),
            (AutoOr::Auto, AutoOr::Auto)
        );

        std::fs::write(&path, r#"{"cross_size": 0.75, "cross_spacing": 2}"#).unwrap();
        assert_eq!(
            load_settings(&path),
            Settings::default(),
            "absolute cross lengths, from before they were relative, start automatic"
        );

        for text in ["[1,2]", "42", "null", "{ not json", ""] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(load_settings(&path), Settings::default(), "{text:?}");
        }
    }

    #[test]
    fn settings_round_trip_through_a_file() {
        let dir = TempDir::new("palette");
        let path = dir.join("nested").join("phenomesh").join("settings.json");
        let mut s = Settings::default();
        s.set_palette(Preset::Figure6.palette());
        s.checker = true;
        save_settings(&path, &s).unwrap();
        assert_eq!(load_settings(&path), s);
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["settings.json"]);
        s.checker = false;
        save_settings(&path, &s).unwrap();
        assert_eq!(load_settings(&path), s);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("\"#1F3FBF\"") && text.contains("\"#C8D850\""),
            "{text}"
        );

        assert_eq!(load_settings(&dir.join("absent.json")), Settings::default());
        assert_eq!(load_settings(&dir), Settings::default(), "a directory");
        let binary = dir.join("binary.json");
        std::fs::write(&binary, [0xFF, 0xFE, 0x00, 0x80]).unwrap();
        assert_eq!(load_settings(&binary), Settings::default());
    }

    #[test]
    fn pattern_settings_parse_and_fall_back() {
        let dir = TempDir::new("palette");
        let path = dir.join("settings.json");
        let d = Settings::default();
        for (pattern, name) in [
            (SurfacePattern::None, "none"),
            (SurfacePattern::Checker, "checker"),
        ] {
            std::fs::write(&path, format!(r#"{{"surface_pattern": "{name}"}}"#)).unwrap();
            assert_eq!(load_settings(&path).surface_pattern, pattern);
        }
        for (axis, name) in [
            (StripeAxis::X, "x"),
            (StripeAxis::Z, "z"),
            (StripeAxis::WtPrincipalAxis, "long"),
        ] {
            std::fs::write(&path, format!(r#"{{"stripe_axis": "{name}"}}"#)).unwrap();
            assert_eq!(load_settings(&path).stripe_axis, axis);
        }

        std::fs::write(
            &path,
            r#"{"surface_pattern": "spots", "pattern_size": -2, "pattern_contrast": 1.5,
                "stripe_axis": "w", "checker": true}"#,
        )
        .unwrap();
        let s = load_settings(&path);
        assert_eq!(s.surface_pattern, d.surface_pattern);
        assert_eq!(s.pattern_size, AutoOr::Auto);
        assert_eq!(s.pattern_contrast, d.pattern_contrast);
        assert_eq!(s.stripe_axis, d.stripe_axis);
        assert!(s.checker);
        std::fs::write(
            &path,
            r#"{"surface_pattern": "checker", "pattern_size": "big", "pattern_contrast": -0.1,
                "stripe_axis": 3}"#,
        )
        .unwrap();
        let s = load_settings(&path);
        assert_eq!(s.surface_pattern, SurfacePattern::Checker);
        assert_eq!(s.pattern_size, AutoOr::Auto);
        assert_eq!(s.pattern_contrast, d.pattern_contrast);
        assert_eq!(s.stripe_axis, d.stripe_axis);
        for c in [0.0, 1.0] {
            std::fs::write(&path, format!(r#"{{"pattern_contrast": {c}}}"#)).unwrap();
            assert_eq!(load_settings(&path).pattern_contrast.get(), c);
        }
    }

    #[test]
    fn orientation_toggles_default_on_round_trip_and_fall_back() {
        let dir = TempDir::new("palette");
        let path = dir.join("settings.json");
        let d = Settings::default();
        assert!(d.show_gizmo && d.export_gizmo, "both on by default");
        for (show, export) in [(false, false), (false, true), (true, false)] {
            let s = Settings {
                show_gizmo: show,
                export_gizmo: export,
                ..Settings::default()
            };
            save_settings(&path, &s).unwrap();
            assert_eq!(load_settings(&path), s, "{show} {export}");
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for key in [
            r#""show_orientation": true"#,
            r#""export_orientation": false"#,
        ] {
            assert!(text.contains(key), "{key} in {text}");
        }
        std::fs::write(&path, r#"{"checker": true}"#).unwrap();
        let s = load_settings(&path);
        assert!(s.checker && s.show_gizmo && s.export_gizmo);
        std::fs::write(
            &path,
            r#"{"show_orientation": "no", "export_orientation": false}"#,
        )
        .unwrap();
        let s = load_settings(&path);
        assert!(s.show_gizmo && !s.export_gizmo);
    }

    #[test]
    fn a_white_png_background_is_saved_once_chosen_and_comes_back() {
        let dir = crate::test_support::TempDir::new("white-settings");
        let path = dir.join("settings.json");
        save_settings(&path, &Settings::default()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("export_background"), "{text}");
        let look = Look {
            export_background: ExportBackground::White,
            ..Look::default()
        };
        save_settings(&path, &Settings::new(&look, true)).unwrap();
        assert_eq!(
            load_settings(&path).look().export_background,
            ExportBackground::White
        );
    }

    #[test]
    fn the_movies_turn_is_saved_once_changed_and_a_file_without_it_loads() {
        let dir = crate::test_support::TempDir::new("movie-turn-settings");
        let path = dir.join("settings.json");
        save_settings(&path, &Settings::default()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("movie_turn"), "{text}");
        assert_eq!(
            load_settings(&path).movie_turn,
            MovieTurn::default(),
            "a file written before the setting existed loads with the default"
        );
        let slow = Settings {
            movie_turn: MovieTurn::Slow,
            ..Settings::default()
        };
        save_settings(&path, &slow).unwrap();
        assert_eq!(load_settings(&path).movie_turn, MovieTurn::Slow);
    }

    #[test]
    fn recent_pairs_are_saved_once_a_pair_opens_and_a_bad_list_is_dropped_alone() {
        use crate::app::recent::{Opened, RecentPair};
        let dir = crate::test_support::TempDir::new("recent-settings");
        let path = dir.join("settings.json");
        save_settings(&path, &Settings::default()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("recent_pairs"), "{text}");
        let opened = |p: &str| Opened::new(Path::new(p), None);
        let settings = Settings {
            recent_pairs: vec![RecentPair([
                opened("/m/WT/animal.obj"),
                opened("/m/KO/animal.obj"),
            ])],
            ..Settings::default()
        };
        save_settings(&path, &settings).unwrap();
        assert_eq!(load_settings(&path), settings);
        std::fs::write(
            &path,
            r#"{"recent_pairs": [["/only/one"]], "checker": true}"#,
        )
        .unwrap();
        let s = load_settings(&path);
        assert!(s.checker && s.recent_pairs.is_empty(), "{s:?}");
    }

    #[test]
    fn surface_names_are_saved_once_typed_and_read_back_cleaned() {
        let dir = TempDir::new("palette");
        let path = dir.join("settings.json");
        save_settings(&path, &Settings::default()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("surface_names"),
            "untouched names stay out: {text}"
        );
        let named = Settings {
            surface_names: SurfaceNames::new("Control", "Mutant"),
            ..Settings::default()
        };
        save_settings(&path, &named).unwrap();
        assert_eq!(load_settings(&path), named);
        std::fs::write(&path, r#"{"surface_names": ["", 3], "checker": true}"#).unwrap();
        let s = load_settings(&path);
        assert!(
            s.checker && s.surface_names.is_default(),
            "a bad pair is ignored alone"
        );
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/app/testdata")
            .join(name)
    }

    fn saved_bytes(s: &Settings) -> Vec<u8> {
        let dir = TempDir::new("palette");
        let path = dir.join("settings.json");
        save_settings(&path, s).unwrap();
        std::fs::read(&path).unwrap()
    }

    #[test]
    fn settings_files_resave_stably() {
        for (input, resaved) in [
            ("settings-default.json", "settings-default.resaved.json"),
            ("settings-custom.json", "settings-custom.resaved.json"),
            ("settings-relative.json", "settings-relative.json"),
            ("settings-damaged.json", "settings-damaged.resaved.json"),
            ("settings-old.json", "settings-old.resaved.json"),
            ("settings-edges.json", "settings-edges.resaved.json"),
            ("settings-array.json", "settings-array.resaved.json"),
        ] {
            for file in [input, resaved] {
                let loaded = load_settings(&fixture(file));
                assert_eq!(
                    String::from_utf8(saved_bytes(&loaded)).unwrap(),
                    std::fs::read_to_string(fixture(resaved)).unwrap(),
                    "{file}"
                );
            }
        }
    }

    #[test]
    fn settings_come_back_through_the_look() {
        for name in [
            "settings-default.json",
            "settings-custom.json",
            "settings-relative.json",
            "settings-damaged.json",
            "settings-old.json",
            "settings-edges.json",
            "settings-array.json",
        ] {
            let s = load_settings(&fixture(name));
            assert_eq!(Settings::new(&s.look(), s.show_numbers), s, "{name}");
        }
    }

    fn f02f082_defaults() -> Settings {
        Settings {
            wt: Rgb([0, 114, 178]),
            ko: Rgb([230, 159, 0]),
            overlap: Rgb([176, 176, 176]),
            lines: LineMode::ByAnimal,
            diverging: DivergingScale::RedBlue,
            sequential: SequentialScale::Viridis,
            cross_size_in_glyph_spacings: AutoOr::Auto,
            cross_spacing_in_voxels: AutoOr::Auto,
            show_crosses: true,
            outline: true,
            checker: false,
            smooth: false,
            surface_pattern: SurfacePattern::None,
            pattern_size: AutoOr::Auto,
            pattern_contrast: UnitInterval(0.35),
            stripe_axis: StripeAxis::WtPrincipalAxis,
            show_gizmo: true,
            export_gizmo: true,
            export_markers: true,
            export_scale_bar: true,
            show_numbers: true,
            export_size: ExportSize::MatchView,
            export_background: ExportBackground::Dark,
            surface_names: SurfaceNames::default(),
            recent_pairs: Vec::new(),
            movie_turn: MovieTurn::default(),
        }
    }

    fn f02f082_defaults_with_4_3_png() -> Settings {
        Settings {
            export_size: ExportSize::from_stored_pixels(PngSize::new(2400, 1800).unwrap()),
            ..f02f082_defaults()
        }
    }

    #[test]
    fn settings_files_load_the_values_f02f082_loaded() {
        assert_eq!(Settings::default(), f02f082_defaults_with_4_3_png());
        assert_eq!(
            load_settings(&fixture("settings-default.json")),
            f02f082_defaults()
        );
        let custom = Settings {
            wt: Rgb([0x12, 0x34, 0x56]),
            ko: Rgb([0xAB, 0xCD, 0xEF]),
            overlap: Rgb([0x0F, 0x0F, 0x0F]),
            lines: LineMode::Fixed(Rgb([0xC8, 0xD8, 0x50])),
            diverging: DivergingScale::BrownTeal,
            sequential: SequentialScale::Greys,
            cross_size_in_glyph_spacings: AutoOr::Auto,
            cross_spacing_in_voxels: AutoOr::Auto,
            show_crosses: false,
            outline: false,
            checker: true,
            smooth: true,
            surface_pattern: SurfacePattern::Stripes,
            pattern_size: AutoOr::Set(1.25),
            pattern_contrast: UnitInterval(0.6),
            stripe_axis: StripeAxis::Y,
            show_gizmo: false,
            export_gizmo: false,
            export_markers: true,
            export_scale_bar: true,
            show_numbers: true,
            export_size: ExportSize::MatchView,
            export_background: ExportBackground::Dark,
            surface_names: SurfaceNames::default(),
            recent_pairs: Vec::new(),
            movie_turn: MovieTurn::default(),
        };
        assert_eq!(load_settings(&fixture("settings-custom.json")), custom);
        assert_eq!(
            load_settings(&fixture("settings-relative.json")),
            Settings {
                cross_size_in_glyph_spacings: AutoOr::Set(0.5),
                cross_spacing_in_voxels: AutoOr::Set(3.0),
                ..custom
            }
        );
        assert_eq!(
            load_settings(&fixture("settings-damaged.json")),
            Settings {
                ko: Rgb([17, 34, 51]),
                lines: LineMode::Fixed(Rgb([171, 205, 239])),
                sequential: SequentialScale::Magma,
                checker: true,
                export_gizmo: false,
                ..f02f082_defaults_with_4_3_png()
            }
        );
        assert_eq!(
            load_settings(&fixture("settings-old.json")),
            Settings {
                wt: Rgb([31, 63, 191]),
                ko: Rgb([47, 168, 47]),
                overlap: Rgb([128, 128, 128]),
                diverging: DivergingScale::PurpleGreen,
                sequential: SequentialScale::Cividis,
                show_crosses: false,
                smooth: true,
                ..f02f082_defaults_with_4_3_png()
            }
        );
        assert_eq!(
            load_settings(&fixture("settings-edges.json")),
            Settings {
                surface_pattern: SurfacePattern::Checker,
                pattern_contrast: UnitInterval(0.0),
                ..f02f082_defaults_with_4_3_png()
            }
        );
        assert_eq!(
            load_settings(&fixture("settings-array.json")),
            f02f082_defaults_with_4_3_png()
        );
    }

    #[test]
    fn a_png_size_no_gpu_renders_falls_back_to_the_default_alone() {
        let dir = TempDir::new("palette");
        let path = dir.join("settings.json");
        let bad = r#"{"export_size": {"pixels": {"width": 5, "height": 99999}}, "smooth": true}"#;
        std::fs::write(&path, bad).unwrap();
        let loaded = load_settings(&path);
        assert_eq!(
            loaded.export_size,
            f02f082_defaults_with_4_3_png().export_size
        );
        assert!(loaded.smooth, "the other settings are kept");
        let good = r#"{"export_size": {"pixels": {"width": 2400, "height": 1600}}}"#;
        std::fs::write(&path, good).unwrap();
        let size = PngSize::new(2400, 1600).unwrap();
        assert_eq!(load_settings(&path).export_size.fixed(), Some(size));
    }

    #[test]
    fn temp_names_are_unique_and_beside_the_file() {
        let path = Path::new("/some/dir/settings.json");
        let a = temp_path(path);
        let b = temp_path(path);
        assert_ne!(a, b, "a counter tells them apart");
        for t in [&a, &b] {
            assert_eq!(
                t.parent(),
                path.parent(),
                "same folder, so the rename is atomic"
            );
            let name = t.file_name().unwrap().to_str().unwrap();
            assert!(name.starts_with("settings.json."), "{name}");
            assert!(name.contains(&std::process::id().to_string()), "{name}");
            assert!(name.ends_with(".tmp"), "{name}");
        }
    }

    #[test]
    fn concurrent_saves_to_one_file_all_succeed() {
        let dir = TempDir::new("palette");
        let path = dir.join("settings.json");
        std::thread::scope(|scope| {
            for t in 0..8 {
                let path = &path;
                scope.spawn(move || {
                    for k in 0..25 {
                        let s = Settings {
                            cross_size_in_glyph_spacings: AutoOr::Set(1.0 + (t * 25 + k) as f32),
                            ..Settings::default()
                        };
                        save_settings(path, &s).unwrap();
                    }
                });
            }
        });
        assert!(load_settings(&path).cross_size_in_glyph_spacings.is_set());
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["settings.json"]);
    }
}
