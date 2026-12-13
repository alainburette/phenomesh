pub mod matrix;
pub mod preview;

use super::camera::OrbitCamera;
use super::chain::Comparisons;
use super::colormap::{
    bar_height, ColorBar, SwatchKey, COMPACT_LEGEND_BELOW, KEY_CROSS, KEY_ROW_GAP_PT, KEY_SWATCH_PT,
};
use super::dialogs::{FileDialogs, FileFilter};
use super::names::SurfaceNames;
use super::notation;
use super::orientation::{
    gizmo_centre, orientation_axes, Mark, Orientation, GIZMO_MARGIN_PT, GIZMO_SIZE_PT, LABEL_FILL,
    LABEL_OUTLINE, LINE_GRAY, OUTLINE_OFFSETS,
};
use super::render::{
    Background, LayerDraw, LayerKey, SceneRenderer, Shot, StrandDraw, Style, Swatch, EXPORT_SCALE,
};
use super::{CompareApp, Role};
use crate::align::{FitKind, PerFit, Similarity};
use crate::compare::{nested_meshes_for, Prepared};
use crate::metrics::{iso8601_utc, to_csv, CsvHeader, MetricRow};
use crate::nested::NestedSurfaces;
use crate::obj::display_name;
use crate::stl::write_stl_binary;
use ab_glyph::{point, Font, FontRef, PxScale, ScaleFont};
use anyhow::Context;
use glam::{Mat4, Vec2, Vec3};
use openh264::encoder::{
    BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, RateControlMode, UsageType,
    VuiConfig,
};
use openh264::formats::{RgbaSliceU8, YUVBuffer};
use openh264::OpenH264API;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::SystemTime;

pub fn fit_caption(fit: FitKind, scale: f64, nudged: bool) -> String {
    let (name, scale) = match fit {
        FitKind::Rigid => ("Rigid", String::new()),
        FitKind::Scaled => ("Scaled", format!(" {}", notation::scale_factor(scale))),
        FitKind::AsExported => ("As exported", String::new()),
    };
    let nudged = if nudged { " (nudged)" } else { "" };
    format!("{name} fit{scale}{nudged}")
}

pub fn ko_tile_label(name: &str, fit: FitKind, scale: f64) -> String {
    match fit {
        FitKind::Rigid => name.to_string(),
        FitKind::Scaled => format!("{name} · scaled {}", notation::scale_factor(scale)),
        FitKind::AsExported => format!("{name} · as exported"),
    }
}

pub fn stl_paths(base: &Path, fit: FitKind) -> [PathBuf; 3] {
    let tag = fit.csv_name();
    ["s2_aligned", "intersection", "union"].map(|part| {
        let mut name = base.as_os_str().to_owned();
        name.push(format!("_{part}_{tag}.stl"));
        PathBuf::from(name)
    })
}

pub fn default_name(wt: &Path, ko: &Path) -> String {
    let stem = |p: &Path| {
        p.file_stem().map_or_else(
            || "object".to_string(),
            |s| s.to_string_lossy().into_owned(),
        )
    };
    format!("compare_{}_vs_{}", stem(wt), stem(ko))
}

/// `path` with `ext` appended when it has no extension (a dialog may return what was typed).
pub fn with_extension(path: PathBuf, ext: &str) -> PathBuf {
    if path.extension().is_some() {
        path
    } else {
        path.with_extension(ext)
    }
}

pub fn stl_base(path: PathBuf) -> PathBuf {
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("stl"))
    {
        path.with_extension("")
    } else {
        path
    }
}

fn save_error(name: &str, folder: &Path, e: &anyhow::Error) -> String {
    use std::io::ErrorKind;
    let io = e
        .chain()
        .find_map(|cause| cause.downcast_ref::<std::io::Error>());
    let Some(io) = io else {
        return format!("{name} was not saved: {e:#}. Try saving it again.");
    };
    let folder = folder_label(folder);
    match io.kind() {
        ErrorKind::PermissionDenied => format!(
            "{name} was not saved: you may not write in {folder}. Save it in another folder."
        ),
        ErrorKind::NotFound => {
            format!("{name} was not saved: {folder} is no longer there. Save it in another folder.")
        }
        ErrorKind::StorageFull => {
            format!("{name} was not saved: the disk is full. Free some room, or save it elsewhere.")
        }
        ErrorKind::ReadOnlyFilesystem => format!(
            "{name} was not saved: {folder} is on a read-only disk. Save it in another folder."
        ),
        kind => format!("{name} was not saved: {kind}. Try again, or save it in another folder."),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into(),
    )
}

pub fn folder_label(folder: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home
        .as_deref()
        .and_then(|home| folder.strip_prefix(home).ok())
    {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~/{}", rest.display()),
        None => folder.display().to_string(),
    }
}

pub fn show_folder(folder: &Path) {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "explorer"
    } else {
        "xdg-open"
    };
    if let Err(e) = std::process::Command::new(program).arg(folder).spawn() {
        log::warn!("cannot show {}: {e}", folder.display());
    }
}

pub struct CsvRequest {
    pub rows: Vec<MetricRow>,
    pub header: CsvHeader,
}

impl CsvRequest {
    pub fn write(&self, path: &Path) -> anyhow::Result<String> {
        std::fs::write(path, to_csv(&self.rows, &self.header))
            .with_context(|| format!("cannot write {}", path.display()))?;
        Ok(format!("Saved {}", file_name(path)))
    }
}

pub enum NestedSource {
    Ready(Arc<NestedSurfaces>),
    Compute {
        comparisons: Arc<Comparisons>,
        fit: FitKind,
    },
}

pub struct StlRequest {
    pub ko: Arc<Prepared>,
    pub total_pose: Similarity,
    pub fit: FitKind,
    pub nested: NestedSource,
}

impl StlRequest {
    pub fn write(&self, base: &Path) -> anyhow::Result<String> {
        let paths = stl_paths(base, self.fit);
        let computed;
        let (intersection, union) = match &self.nested {
            NestedSource::Ready(n) => (&n.intersection, n.union.mesh()),
            NestedSource::Compute { comparisons, fit } => {
                let comparison = comparisons
                    .fit(*fit)
                    .with_context(|| format!("the {} fit has no comparison", fit.label()))?;
                computed = nested_meshes_for(comparison);
                (&computed.intersection, &computed.union)
            }
        };
        let ko = self.ko.mesh.map_positions(|p| self.total_pose.apply(p));
        let parts = [
            ("aligned surface 2", &ko),
            ("intersection", intersection),
            ("union", union),
        ];
        let mut report = StlReport::default();
        for ((what, mesh), path) in parts.into_iter().zip(&paths) {
            if mesh.is_empty() {
                report.skipped.push(what);
                report.remove_outdated(path);
            } else {
                write_stl_binary(path, mesh)?;
                report.saved.push(file_name(path));
            }
        }
        Ok(report.message())
    }
}

#[derive(Default)]
struct StlReport {
    saved: Vec<String>,
    skipped: Vec<&'static str>,
    removed: Vec<String>,
    not_removed: Vec<String>,
}

impl StlReport {
    fn remove_outdated(&mut self, path: &Path) {
        if path.is_file() {
            match std::fs::remove_file(path) {
                Ok(()) => self.removed.push(file_name(path)),
                Err(e) => self.not_removed.push(format!("{} ({e})", file_name(path))),
            }
        }
    }

    fn message(&self) -> String {
        let mut message = format!("Saved {}", self.saved.join(", "));
        if !self.skipped.is_empty() {
            message.push_str(&format!(
                ". Not written because empty (no overlap at this alignment): {}",
                self.skipped.join(", ")
            ));
        }
        if !self.removed.is_empty() {
            message.push_str(&format!(
                "; removed the outdated {} from an earlier export",
                self.removed.join(", ")
            ));
        }
        if !self.not_removed.is_empty() {
            message.push_str(&format!(
                "; could not remove the outdated {}",
                self.not_removed.join(", ")
            ));
        }
        message
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Annotations {
    pub caption: String,
    pub letter: Option<&'static str>,
    pub bar: Option<ColorBar>,
    pub key: Option<SwatchKey>,
    pub orientation: Option<Orientation>,
    pub annotation_px_per_pt: f32,
    pub ink: Ink,
    pub markers: Vec<PlacedMarker>,
    pub scale_bar: Option<ScaleBar>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScaleBar {
    pub px: f32,
    pub label: String,
}

const SCALE_BAR_MAX_SHARE: f32 = 0.2;

pub const SCALE_BAR_MIN_WIDTH_PT: f32 = 480.0;

pub const SCALE_BAR_LINE_PT: f32 = 2.0;
pub const SCALE_BAR_TICK_PT: f32 = 6.0;

pub fn scale_bar(px_per_unit: f32, width_pt: f32, scale: f32, units: &str) -> Option<ScaleBar> {
    if !(width_pt >= SCALE_BAR_MIN_WIDTH_PT && px_per_unit.is_finite() && px_per_unit > 0.0) {
        return None;
    }
    let most = f64::from(SCALE_BAR_MAX_SHARE * width_pt * scale / px_per_unit);
    let decade = 10f64.powf(most.log10().floor());
    let length = [5.0, 2.0, 1.0]
        .into_iter()
        .map(|m| m * decade)
        .find(|&l| l <= most)?;
    let places = decimal_places(decade);
    let number = format!("{length:.places$}");
    let label = match units.trim() {
        "" => format!("{number} at centre"),
        units => format!("{number} {units} at centre"),
    };
    Some(ScaleBar {
        px: (length * f64::from(px_per_unit)) as f32,
        label,
    })
}

fn decimal_places(decade: f64) -> usize {
    (-decade.log10()).max(0.0) as usize
}

fn scale_bar_width_pt(bar: &ScaleBar, scale: f32) -> f32 {
    let Ok(font) = FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT) else {
        return 0.0;
    };
    let label = text_width(&font, scale_for(&font, TICK_PT * scale), &bar.label);
    MARGIN_PT + bar.px.max(label) / scale
}

fn draw_scale_bar(img: &mut image::RgbaImage, bar: &ScaleBar, scale: f32, ink: Ink) {
    let Ok(font) = FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT) else {
        return;
    };
    let text = scale_for(&font, TICK_PT * scale);
    let [margin, line, tick] = [MARGIN_PT, SCALE_BAR_LINE_PT, SCALE_BAR_TICK_PT].map(|v| v * scale);
    let right = img.width() as f32 - margin;
    let left = right - bar.px;
    let y = margin + 0.5 * tick;
    draw_line(
        img,
        Vec2::new(left, y),
        Vec2::new(right, y),
        line,
        ink.text,
        255,
    );
    for x in [left, right] {
        draw_line(
            img,
            Vec2::new(x, y - 0.5 * tick),
            Vec2::new(x, y + 0.5 * tick),
            line,
            ink.text,
            255,
        );
    }
    let label_x = right - text_width(&font, text, &bar.label);
    draw_text(img, &font, text, (label_x, y + tick), &bar.label, ink.text);
}

fn annotate(img: &mut image::RgbaImage, annotations: Annotations) {
    let Annotations {
        caption,
        letter,
        bar,
        key,
        orientation,
        annotation_px_per_pt: scale,
        ink,
        markers,
        scale_bar,
    } = annotations;
    draw_markers(img, &markers, scale);
    if let Some(bar) = &scale_bar {
        draw_scale_bar(img, bar, scale, ink);
    }
    overlay_in(img, &caption, letter, bar, key.as_ref(), scale, ink);
    if let Some(orientation) = &orientation {
        draw_orientation_in(img, orientation, scale, ink);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportBackground {
    #[default]
    Dark,
    White,
}

impl ExportBackground {
    pub const ALL: [ExportBackground; 2] = [ExportBackground::Dark, ExportBackground::White];

    pub fn label(self) -> &'static str {
        match self {
            ExportBackground::Dark => "Dark",
            ExportBackground::White => "White",
        }
    }

    pub fn render(self, view: Background) -> Background {
        match self {
            ExportBackground::Dark => view,
            ExportBackground::White => Background::White,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ink {
    text: [u8; 3],
    panel: [u8; 3],
    gizmo_line: [u8; 3],
    gizmo_fill: [u8; 3],
    gizmo_outline: [u8; 3],
}

impl Ink {
    pub const ON_DARK: Ink = Ink {
        text: LABEL_GRAY,
        panel: [0, 0, 0],
        gizmo_line: LINE_GRAY,
        gizmo_fill: LABEL_FILL,
        gizmo_outline: LABEL_OUTLINE,
    };
    pub const ON_WHITE: Ink = Ink {
        text: [0x22, 0x22, 0x22],
        panel: [255, 255, 255],
        gizmo_line: [0x55, 0x55, 0x55],
        gizmo_fill: [0x11, 0x11, 0x11],
        gizmo_outline: [255, 255, 255],
    };

    pub fn on(background: Background) -> Ink {
        match background {
            Background::White => Ink::ON_WHITE,
            Background::Plain | Background::Checker { .. } => Ink::ON_DARK,
        }
    }
}

pub struct ScreenshotRequest {
    pub image: image::RgbaImage,
    pub annotations: Annotations,
}

impl ScreenshotRequest {
    pub fn compose(self) -> image::RgbaImage {
        let ScreenshotRequest {
            mut image,
            annotations,
        } = self;
        annotate(&mut image, annotations);
        image
    }

    pub fn write(self, path: &Path) -> anyhow::Result<String> {
        save_png(self.compose(), path)
    }
}

fn save_png(image: image::RgbaImage, path: &Path) -> anyhow::Result<String> {
    image
        .save_with_format(path, image::ImageFormat::Png)
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(format!("Saved {}", file_name(path)))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MovieTurn {
    Quick,
    #[default]
    Steady,
    Slow,
}

impl MovieTurn {
    pub const ALL: [MovieTurn; 3] = [MovieTurn::Quick, MovieTurn::Steady, MovieTurn::Slow];

    pub fn seconds(self) -> u32 {
        match self {
            MovieTurn::Quick => 3,
            MovieTurn::Steady => 6,
            MovieTurn::Slow => 12,
        }
    }

    pub fn frames_per_second(self) -> u32 {
        match self {
            MovieTurn::Quick | MovieTurn::Steady => 24,
            MovieTurn::Slow => 12,
        }
    }

    pub fn frames(self) -> u32 {
        self.seconds() * self.frames_per_second()
    }

    pub fn label(self) -> String {
        format!("{} s", self.seconds())
    }

    pub fn is_default(&self) -> bool {
        *self == MovieTurn::default()
    }
}

const MOVIE_BITS_PER_SECOND: u32 = 20_000_000;
pub const MOVIE_MAX_SIDE: u32 = 1280;

/// Each side is even, as the video's colour is kept at half the size.
pub fn movie_size(png: [u32; 2]) -> ([u32; 2], f32) {
    let shrink = (MOVIE_MAX_SIDE as f32 / png[0].max(png[1]) as f32).min(1.0);
    (
        png.map(|v| (((v as f32 * shrink).round() as u32) & !1).max(2)),
        shrink,
    )
}

#[derive(Clone, Debug, PartialEq)]
pub struct MoviePlan {
    pub turn: MovieTurn,
    plan: FigurePlan,
    markers: Vec<Marker>,
}

pub struct MovieFrames {
    size: [u32; 2],
    frames_per_second: u32,
    pictures: Vec<YUVBuffer>,
}

impl MoviePlan {
    pub fn frame(&self, index: u32) -> FigurePlan {
        self.frame_with(index, &self.markers_by_frame())
    }

    fn camera(&self, index: u32) -> OrbitCamera {
        let mut camera = self.plan.camera;
        camera.yaw += std::f32::consts::TAU * index as f32 / self.turn.frames() as f32;
        camera
    }

    fn markers_by_frame(&self) -> Vec<Vec<PlacedMarker>> {
        let size = self.plan.view.size_px.map(|v| v as f32);
        let scale = self.plan.annotations.annotation_px_per_pt;
        let mut frames: Vec<_> = (0..self.turn.frames())
            .map(|i| place_markers(&self.markers, &self.camera(i), size, scale))
            .collect();
        let hold = (self.turn.frames_per_second() as f32 * NUMBER_HOLD_SECONDS).ceil() as usize;
        steady_labels(&mut frames, hold);
        frames
    }

    fn frame_with(&self, index: u32, markers: &[Vec<PlacedMarker>]) -> FigurePlan {
        let mut plan = self.plan.clone();
        plan.camera = self.camera(index);
        plan.annotations.markers = markers
            .get(index as usize % markers.len().max(1))
            .cloned()
            .unwrap_or_default();
        if let Some(o) = &mut plan.annotations.orientation {
            o.axes = orientation_axes(plan.camera.view());
        }
        plan
    }

    pub fn render(
        &self,
        rs: &egui_wgpu::RenderState,
        scene: &mut SceneRenderer,
    ) -> Option<MovieFrames> {
        let size = self.plan.view.size_px;
        let markers = self.markers_by_frame();
        let pictures = (0..self.turn.frames())
            .map(|i| {
                let Picture::View(view) = self.frame_with(i, &markers).render(rs, scene)? else {
                    return None;
                };
                let image = view.compose();
                let dimensions = size.map(|v| v as usize);
                (image.dimensions() == (size[0], size[1])).then(|| {
                    YUVBuffer::from_rgb_source(RgbaSliceU8::new(
                        image.as_raw(),
                        (dimensions[0], dimensions[1]),
                    ))
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(MovieFrames {
            size,
            frames_per_second: self.turn.frames_per_second(),
            pictures,
        })
    }
}

fn pair_bounds(wt: &Prepared, ko: &Prepared, pose: &Similarity) -> Option<(Vec3, Vec3)> {
    let ko_model = pose.to_mat4();
    let ko_points = ko
        .mesh
        .positions
        .iter()
        .map(|p| ko_model.transform_point3(*p));
    wt.mesh
        .positions
        .iter()
        .copied()
        .chain(ko_points)
        .fold(None, |bounds, p| match bounds {
            None => Some((p, p)),
            Some((lo, hi)) => Some((lo.min(p), hi.max(p))),
        })
}

fn nal_units(stream: &[u8]) -> Vec<&[u8]> {
    let starts: Vec<usize> = stream
        .windows(3)
        .enumerate()
        .filter(|(_, w)| *w == [0, 0, 1])
        .map(|(i, _)| i + 3)
        .collect();
    starts
        .iter()
        .enumerate()
        .map(|(n, &start)| {
            let end = starts.get(n + 1).map_or(stream.len(), |next| next - 3);
            let unit = &stream[start..end];
            // A four-byte start code leaves a zero on the unit before it.
            let zeros = unit.iter().rev().take_while(|b| **b == 0).count();
            &unit[..unit.len() - zeros]
        })
        .collect()
}

fn write_mp4(movie: MovieFrames, path: &Path) -> anyhow::Result<()> {
    let write_err = || format!("cannot write {}", path.display());
    let [width, height] = movie.size.map(u16::try_from);
    let (width, height) = (width?, height?);
    // The picture's colour is BT.601, as the library converts it.
    let config = EncoderConfig::new()
        .bitrate(BitRate::from_bps(MOVIE_BITS_PER_SECOND))
        .max_frame_rate(FrameRate::from_hz(movie.frames_per_second as f32))
        .rate_control_mode(RateControlMode::Quality)
        .usage_type(UsageType::ScreenContentRealTime)
        .adaptive_quantization(false)
        .background_detection(false)
        .intra_frame_period(IntraFramePeriod::from_num_frames(movie.frames_per_second))
        .skip_frames(false)
        .vui(VuiConfig::bt601());
    let mut encoder = Encoder::with_api_config(OpenH264API::from_source(), config)?;
    let (mut sps, mut pps) = (Vec::new(), Vec::new());
    let mut samples = Vec::with_capacity(movie.pictures.len());
    for picture in &movie.pictures {
        let stream = encoder.encode(picture)?.to_vec();
        // The container wants each unit behind its length, and the parameter sets in its header.
        let mut sample = Vec::new();
        let mut sync = false;
        for unit in nal_units(&stream) {
            match unit.first().map(|b| b & 0x1f) {
                Some(7) if sps.is_empty() => sps = unit.to_vec(),
                Some(8) if pps.is_empty() => pps = unit.to_vec(),
                Some(kind @ (1 | 5)) => {
                    sync |= kind == 5;
                    sample.extend((unit.len() as u32).to_be_bytes());
                    sample.extend(unit);
                }
                _ => {}
            }
        }
        anyhow::ensure!(!sample.is_empty(), "the encoder dropped a frame");
        samples.push((sync, sample));
    }
    anyhow::ensure!(
        !sps.is_empty() && !pps.is_empty(),
        "the encoder wrote no header"
    );
    let file = std::fs::File::create(path).with_context(write_err)?;
    let brand = |name: &str| name.parse::<mp4::FourCC>();
    let mut writer = mp4::Mp4Writer::write_start(
        std::io::BufWriter::new(file),
        &mp4::Mp4Config {
            major_brand: brand("isom")?,
            minor_version: 512,
            compatible_brands: vec![
                brand("isom")?,
                brand("iso2")?,
                brand("avc1")?,
                brand("mp41")?,
            ],
            timescale: movie.frames_per_second * 1000,
        },
    )
    .with_context(write_err)?;
    // The file and the track count in the same units, a frame lasting a thousand of them: with
    // the file in milliseconds, its length is cut by the whole milliseconds a frame loses.
    writer
        .add_track(&mp4::TrackConfig {
            track_type: mp4::TrackType::Video,
            timescale: movie.frames_per_second * 1000,
            language: "und".to_string(),
            media_conf: mp4::MediaConfig::AvcConfig(mp4::AvcConfig {
                width,
                height,
                seq_param_set: sps,
                pic_param_set: pps,
            }),
        })
        .with_context(write_err)?;
    for (i, (is_sync, bytes)) in samples.into_iter().enumerate() {
        writer
            .write_sample(
                1,
                &mp4::Mp4Sample {
                    start_time: i as u64 * 1000,
                    duration: 1000,
                    rendering_offset: 0,
                    is_sync,
                    bytes: bytes.into(),
                },
            )
            .with_context(write_err)?;
    }
    writer.write_end().with_context(write_err)?;
    Ok(())
}

#[cfg(test)]
pub struct Mp4Summary {
    pub size: [u32; 2],
    pub seconds: f64,
    pub keys: Vec<bool>,
    pub pictures: Vec<Vec<u8>>,
}

#[cfg(test)]
pub fn read_mp4(bytes: &[u8]) -> Mp4Summary {
    use openh264::formats::YUVSource;
    let mut reader = mp4::Mp4Reader::read_header(std::io::Cursor::new(bytes), bytes.len() as u64)
        .expect("an MP4");
    let (&id, track) = reader.tracks().iter().next().expect("a track");
    assert_eq!(track.media_type().unwrap(), mp4::MediaType::H264);
    let size = [u32::from(track.width()), u32::from(track.height())];
    let seconds = track.duration().as_secs_f64();
    let (sps, pps) = (
        track.sequence_parameter_set().expect("an SPS").to_vec(),
        track.picture_parameter_set().expect("a PPS").to_vec(),
    );
    let mut decoder = openh264::decoder::Decoder::new().expect("a decoder");
    let mut keys = Vec::new();
    let mut pictures = Vec::new();
    for n in 1..=track.sample_count() {
        let sample = reader.read_sample(id, n).unwrap().expect("a sample");
        keys.push(sample.is_sync);
        let mut stream = Vec::new();
        if sample.is_sync {
            for header in [&sps, &pps] {
                stream.extend([0, 0, 0, 1]);
                stream.extend(header.iter());
            }
        }
        let mut rest = &sample.bytes[..];
        while !rest.is_empty() {
            let len = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
            stream.extend([0, 0, 0, 1]);
            stream.extend(&rest[4..4 + len]);
            rest = &rest[4 + len..];
        }
        let yuv = decoder
            .decode(&stream)
            .expect("decodes")
            .expect("a picture");
        let mut rgb = vec![0; yuv.rgb8_len()];
        yuv.write_rgb8(&mut rgb);
        pictures.push(rgb);
    }
    Mp4Summary {
        size,
        seconds,
        keys,
        pictures,
    }
}

pub const PNG_SIDES: std::ops::RangeInclusive<u32> = 256..=16_384;
pub const MAX_EXPORT_PIXELS: u64 = 1 << 25;
const BYTES_PER_PIXEL: u64 = 26;
const MAX_RENDER_BYTES: u64 = 1 << 30;
const _: () = assert!(MAX_EXPORT_PIXELS * BYTES_PER_PIXEL < MAX_RENDER_BYTES);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "UncheckedPngSize")]
pub struct PngSize {
    width: u32,
    height: u32,
}

#[derive(Deserialize)]
struct UncheckedPngSize {
    width: u32,
    height: u32,
}

impl TryFrom<UncheckedPngSize> for PngSize {
    type Error = String;

    fn try_from(size: UncheckedPngSize) -> Result<Self, String> {
        PngSize::new(size.width, size.height).ok_or_else(|| {
            format!(
                "{} × {} px: each side must be {} to {} px",
                size.width,
                size.height,
                PNG_SIDES.start(),
                PNG_SIDES.end()
            )
        })
    }
}

impl PngSize {
    pub fn new(width: u32, height: u32) -> Option<Self> {
        (PNG_SIDES.contains(&width) && PNG_SIDES.contains(&height))
            .then_some(PngSize { width, height })
    }

    pub fn nearest(size: [u32; 2]) -> Self {
        let [width, height] = size.map(|v| v.clamp(*PNG_SIDES.start(), *PNG_SIDES.end()));
        PngSize { width, height }
    }

    pub fn get(self) -> [u32; 2] {
        [self.width, self.height]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PngPreset {
    name: &'static str,
    size: PngSize,
}

impl PngPreset {
    pub fn name(self) -> &'static str {
        self.name
    }

    pub fn size(self) -> PngSize {
        self.size
    }
}

const PRESET_PRINT_INCHES: u32 = 8;
const PRINT_DPI: u32 = 300;
const PRESET_WIDTH: u32 = PRESET_PRINT_INCHES * PRINT_DPI;

const fn preset(name: &'static str, height: u32) -> PngPreset {
    PngPreset {
        name,
        size: PngSize {
            width: PRESET_WIDTH,
            height,
        },
    }
}

pub const PNG_PRESETS: [PngPreset; 4] = [
    preset("4:3", 1800),
    preset("3:2", 1600),
    preset("1:1", 2400),
    preset("16:9", 1350),
];

const PRESET_MIN_SIDES: [f32; 2] = {
    let [mut width, mut height] = [u32::MAX; 2];
    let mut i = 0;
    while i < PNG_PRESETS.len() {
        let size = PNG_PRESETS[i].size;
        if size.width < width {
            width = size.width;
        }
        if size.height < height {
            height = size.height;
        }
        i += 1;
    }
    [width as f32, height as f32]
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredExportSize", into = "StoredExportSize")]
pub enum ExportSize {
    MatchView,
    Preset(PngPreset),
    Custom(PngSize),
}

impl Default for ExportSize {
    fn default() -> Self {
        ExportSize::Preset(PNG_PRESETS[0])
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredExportSize {
    MatchView,
    Pixels(PngSize),
}

impl From<StoredExportSize> for ExportSize {
    fn from(stored: StoredExportSize) -> Self {
        match stored {
            StoredExportSize::MatchView => ExportSize::MatchView,
            StoredExportSize::Pixels(size) => ExportSize::from_stored_pixels(size),
        }
    }
}

impl From<ExportSize> for StoredExportSize {
    fn from(size: ExportSize) -> Self {
        size.fixed()
            .map_or(StoredExportSize::MatchView, StoredExportSize::Pixels)
    }
}

impl ExportSize {
    pub fn from_stored_pixels(size: PngSize) -> ExportSize {
        PNG_PRESETS
            .into_iter()
            .find(|preset| preset.size == size)
            .map_or(ExportSize::Custom(size), ExportSize::Preset)
    }

    pub fn fixed(self) -> Option<PngSize> {
        match self {
            ExportSize::MatchView => None,
            ExportSize::Preset(preset) => Some(preset.size),
            ExportSize::Custom(size) => Some(size),
        }
    }

    pub fn requested(self, view_px: [u32; 2]) -> Option<[u32; 2]> {
        match self.fixed() {
            Some(size) => Some(size.get()),
            None if view_px.contains(&0) => None,
            None => Some(view_px.map(|v| v.saturating_mul(EXPORT_SCALE))),
        }
    }

    pub fn resolve(self, view_px: [u32; 2], max_side: u32) -> Option<[u32; 2]> {
        Some(within_limits(self.requested(view_px)?, max_side))
    }

    pub fn pixels_per_point(self, view_ppp: f32) -> f32 {
        match self {
            ExportSize::MatchView => view_ppp,
            ExportSize::Preset(_) | ExportSize::Custom(_) => 1.0,
        }
    }

    pub fn annotation_scale(self, png: [u32; 2]) -> f32 {
        match self {
            ExportSize::MatchView => EXPORT_SCALE as f32,
            ExportSize::Preset(_) | ExportSize::Custom(_) => scale_with_picture(png).max(1.0),
        }
    }

    pub fn labels_crowd(self, png: [u32; 2]) -> bool {
        self != ExportSize::MatchView && scale_with_picture(png) < 1.0
    }

    pub fn label(self) -> &'static str {
        match self {
            ExportSize::MatchView => "Match view",
            ExportSize::Preset(preset) => preset.name,
            ExportSize::Custom(_) => "Custom",
        }
    }
}

fn scale_with_picture(png: [u32; 2]) -> f32 {
    let [w, h] = png.map(|v| v as f32);
    let fit = (w / PRESET_MIN_SIDES[0]).min(h / PRESET_MIN_SIDES[1]);
    EXPORT_SCALE as f32 * fit
}

fn within_limits(size: [u32; 2], max_side: u32) -> [u32; 2] {
    let mut size = size.map(u64::from);
    let longest = size[0].max(size[1]);
    let max_side = u64::from(max_side.max(1));
    if longest > max_side {
        size = size.map(|v| (v * max_side / longest).max(1));
    }
    let pixels = size[0] * size[1];
    if pixels > MAX_EXPORT_PIXELS {
        let k = (MAX_EXPORT_PIXELS as f64 / pixels as f64).sqrt();
        size = size.map(|v| ((v as f64 * k) as u64).max(1));
    }
    size.map(|v| v as u32)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Framing {
    pub frame: Option<egui::Rect>,
    pub camera: OrbitCamera,
    pub line_scale: f32,
    pub annotation_scale: f32,
}

impl Framing {
    pub fn new(size: ExportSize, camera: OrbitCamera, view: egui::Rect, max_side: u32) -> Self {
        let Some(fixed) = size.fixed() else {
            return Framing {
                frame: None,
                camera,
                line_scale: 1.0,
                annotation_scale: 1.0,
            };
        };
        let [w, h] = fixed.get().map(|v| v as f32);
        let k = (view.width() / w).min(view.height() / h);
        let frame = egui::Rect::from_center_size(view.center(), egui::vec2(w * k, h * k));
        let png = within_limits(fixed.get(), max_side);
        let in_frame = |png_scale: f32| frame.width() * png_scale / png[0] as f32;
        Framing {
            frame: Some(frame),
            camera: camera.around_frame(view.size().into(), frame.size().into()),
            line_scale: in_frame(EXPORT_SCALE as f32),
            annotation_scale: in_frame(size.annotation_scale(png)),
        }
    }
}

pub const FIGURE_GUTTER: u32 = 24;

/// Plain ones: the PNG font has no glyph for the wider Unicode spaces and drew a box.
const PANEL_LETTER_GAP: &str = "  ";

const WT_PANEL_LETTER: &str = "A";
const KO_PANEL_LETTER: &str = "B";
pub(super) const SCENE_PANEL_LETTER: &str = "C";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanelRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl PanelRect {
    pub fn size(&self) -> [u32; 2] {
        [self.w, self.h]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FigureLayout {
    pub canvas: [u32; 2],
    pub wt: PanelRect,
    pub ko: PanelRect,
    pub scene: PanelRect,
}

pub fn figure_layout(scene: [u32; 2]) -> FigureLayout {
    let [sw, sh] = scene.map(|v| v.max(1));
    let g = FIGURE_GUTTER;
    let tw = (sw.saturating_sub(g) / 2).max(1);
    let th = ((u64::from(tw) * u64::from(sh) + u64::from(sw) / 2) / u64::from(sw)).max(1) as u32;
    let tile = |x| PanelRect {
        x,
        y: g,
        w: tw,
        h: th,
    };
    FigureLayout {
        canvas: [sw + 2 * g, 3 * g + th + sh],
        wt: tile(g),
        ko: tile((g + sw - tw).max(g + tw)),
        scene: PanelRect {
            x: g,
            y: 2 * g + th,
            w: sw,
            h: sh,
        },
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FigurePlan {
    pub camera: OrbitCamera,
    pub background: Background,
    pub pixels_per_point: f32,
    pub shrink: f32,
    pub view: Shot,
    pub annotations: Annotations,
    pub tiles: Option<Tiles>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tiles {
    pub camera: OrbitCamera,
    pub wt: LayerDraw,
    pub ko: LayerDraw,
    pub wt_label: String,
    pub ko_label: String,
    pub scale_bar: Option<ScaleBar>,
}

impl FigurePlan {
    pub fn canvas(&self) -> [u32; 2] {
        match self.tiles {
            Some(_) => figure_layout(self.view.size_px).canvas,
            None => self.view.size_px,
        }
    }

    pub fn render(
        &self,
        rs: &egui_wgpu::RenderState,
        scene: &mut SceneRenderer,
    ) -> Option<Picture> {
        let layout = figure_layout(self.view.size_px);
        let tile_strands = StrandDraw {
            show_strands: false,
            show_crosses: false,
            ..self.view.strands
        };
        let tile = |rect: PanelRect, layer: LayerDraw| Shot {
            size_px: rect.size(),
            layers: vec![layer],
            strands: tile_strands,
        };
        let mut images = Vec::new();
        if let Some(tiles) = &self.tiles {
            images.extend(scene.render_shots(
                rs,
                self.pixels_per_point,
                self.shrink,
                &tiles.camera,
                self.background,
                &[tile(layout.wt, tiles.wt), tile(layout.ko, tiles.ko)],
            )?);
        }
        images.extend(scene.render_shots(
            rs,
            self.pixels_per_point,
            self.shrink,
            &self.camera,
            self.background,
            std::slice::from_ref(&self.view),
        )?);
        let mut images = images.into_iter();
        let annotations = self.annotations.clone();
        Some(match &self.tiles {
            Some(tiles) => Picture::Figure(Box::new(FigureRequest {
                layout,
                wt: images.next()?,
                ko: images.next()?,
                wt_label: tiles.wt_label.clone(),
                ko_label: tiles.ko_label.clone(),
                tile_scale_bar: tiles.scale_bar.clone(),
                scene: images.next()?,
                gutter: self.background.clear_color().0,
                scene_annotations: annotations,
            })),
            None => Picture::View(Box::new(ScreenshotRequest {
                image: images.next()?,
                annotations,
            })),
        })
    }
}

pub enum Picture {
    View(Box<ScreenshotRequest>),
    Figure(Box<FigureRequest>),
}

impl Picture {
    pub fn compose(self) -> image::RgbaImage {
        match self {
            Picture::View(view) => view.compose(),
            Picture::Figure(figure) => figure.compose(),
        }
    }
}

const TILE_FRAMING_POINTS: usize = 4096;

fn pair_camera(
    camera: &OrbitCamera,
    wt: &Prepared,
    ko: &Prepared,
    pose: &Similarity,
    tile: [u32; 2],
) -> OrbitCamera {
    let spread = |p: &Prepared| {
        let step = (p.mesh.positions.len() / TILE_FRAMING_POINTS).max(1);
        p.mesh
            .positions
            .iter()
            .step_by(step)
            .copied()
            .collect::<Vec<_>>()
    };
    let ko_model = pose.to_mat4();
    let points = spread(wt)
        .into_iter()
        .chain(spread(ko).into_iter().map(|p| ko_model.transform_point3(p)));
    let mut framed = *camera;
    framed.fit_points(points, tile.map(|v| v as f32));
    framed
}

pub struct FigureRequest {
    pub layout: FigureLayout,
    pub wt: image::RgbaImage,
    pub ko: image::RgbaImage,
    pub wt_label: String,
    pub ko_label: String,
    pub tile_scale_bar: Option<ScaleBar>,
    pub scene: image::RgbaImage,
    pub gutter: [u8; 3],
    pub scene_annotations: Annotations,
}

impl FigureRequest {
    pub fn compose(self) -> image::RgbaImage {
        let FigureRequest {
            layout: d,
            mut wt,
            mut ko,
            wt_label,
            ko_label,
            tile_scale_bar,
            mut scene,
            gutter,
            scene_annotations,
        } = self;
        let (scale, ink) = (
            scene_annotations.annotation_px_per_pt,
            scene_annotations.ink,
        );
        let mut reserve_pt = 0.0;
        if let Some(bar) = &tile_scale_bar {
            for tile in [&mut wt, &mut ko] {
                draw_scale_bar(tile, bar, scale, ink);
            }
            reserve_pt = scale_bar_width_pt(bar, scale) + TEXT_INSET_X_PT;
        }
        label_in(&mut wt, &wt_label, scale, ink, reserve_pt);
        label_in(&mut ko, &ko_label, scale, ink, reserve_pt);
        annotate(&mut scene, scene_annotations);
        let [r, g, b] = gutter;
        let mut canvas =
            image::RgbaImage::from_pixel(d.canvas[0], d.canvas[1], image::Rgba([r, g, b, 255]));
        for (img, r) in [(wt, d.wt), (ko, d.ko), (scene, d.scene)] {
            debug_assert_eq!(img.dimensions(), (r.w, r.h));
            image::imageops::replace(&mut canvas, &img, i64::from(r.x), i64::from(r.y));
        }
        canvas
    }

    pub fn write(self, path: &Path) -> anyhow::Result<String> {
        save_png(self.compose(), path)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportKind {
    Csv,
    Stl,
    Png,
    Figure,
    Movie,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    NotCompared,
    Stale,
    FitUnavailable { fit: FitKind, reason: String },
    NoView,
    NoGpu,
    Busy,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NotCompared => {
                f.write_str("Needs both surfaces open, aligned and compared, with no job running")
            }
            Refusal::Stale => f.write_str("Waits until the results shown are up to date"),
            Refusal::FitUnavailable { fit, reason } => {
                write!(f, "The {} fit is not available: {reason}", fit.label())
            }
            Refusal::NoView => f.write_str("Waits for the 3D view to be drawn"),
            Refusal::NoGpu => f.write_str("Needs a GPU, and none is available"),
            Refusal::Busy => f.write_str("Already being saved"),
        }
    }
}

#[derive(Clone)]
pub struct ExportState {
    pub now: SystemTime,
    pub stale: bool,
    pub gpu: bool,
    pub max_side: u32,
    pub view_px: [u32; 2],
    pub size: ExportSize,
    pub movie_turn: MovieTurn,
    pub run: Option<Run>,
}

#[derive(Clone)]
pub struct Run {
    pub wt: Arc<Prepared>,
    pub ko: Arc<Prepared>,
    pub names: SurfaceNames,
    pub comparisons: Arc<Comparisons>,
    pub units: String,
    pub active: FitKind,
    pub pose: Similarity,
    pub nested: Option<Arc<NestedSurfaces>>,
    pub view: ViewDraw,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ViewDraw {
    pub camera: OrbitCamera,
    pub pixels_per_point: f32,
    pub layers: Vec<LayerDraw>,
    pub strands: StrandDraw,
    pub background: Background,
    pub caption: String,
    pub bar: Option<ColorBar>,
    pub key: Option<SwatchKey>,
    pub orientation: Option<Orientation>,
    pub markers: Vec<Marker>,
    pub scale_bar: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Marker {
    pub position: glam::Vec3,
    pub outward: glam::Vec3,
    pub number: usize,
    pub marked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedMarker {
    pub at: [f32; 2],
    pub label_bottom_left: [f32; 2],
    pub number: usize,
    pub marked: bool,
    pub behind: bool,
}

pub const BEHIND_OPACITY: f32 = 0.4;

pub const MARKER_RADIUS_PT: f32 = 9.0;
pub const MARKED_MARKER_RADIUS_PT: f32 = 13.0;

pub fn marker_radius_pt(marked: bool) -> f32 {
    if marked {
        MARKED_MARKER_RADIUS_PT
    } else {
        MARKER_RADIUS_PT
    }
}
pub const MARKER_NUMBER_PT: f32 = 13.0;

pub fn place_markers(
    markers: &[Marker],
    camera: &OrbitCamera,
    size: [f32; 2],
    scale: f32,
) -> Vec<PlacedMarker> {
    let [w, h] = size;
    let view_proj = camera.proj(w / h) * camera.view();
    let eye = camera.eye();
    let mut placed: Vec<_> = markers
        .iter()
        .filter_map(|m| {
            let clip = view_proj * m.position.extend(1.0);
            (clip.w > 0.0).then(|| {
                let ndc = clip.truncate() / clip.w;
                let at = [(ndc.x + 1.0) * 0.5 * w, (1.0 - ndc.y) * 0.5 * h];
                PlacedMarker {
                    at,
                    label_bottom_left: at,
                    number: m.number,
                    marked: m.marked,
                    behind: (eye - m.position).dot(m.outward) <= 0.0,
                }
            })
        })
        .collect();
    space_labels(&mut placed, scale);
    placed
}

const LABEL_SIDES: [[f32; 2]; 8] = [
    [1.0, -1.0],
    [1.0, 1.0],
    [-1.0, -1.0],
    [-1.0, 1.0],
    [1.0, 0.0],
    [-1.0, 0.0],
    [0.0, -1.0],
    [0.0, 1.0],
];

const DIGIT_WIDTH_PER_HEIGHT: f32 = 0.6;

#[derive(Clone, Copy)]
struct LabelBox {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl LabelBox {
    fn apart(&self, other: &LabelBox) -> bool {
        self.right <= other.left
            || other.right <= self.left
            || self.bottom <= other.top
            || other.bottom <= self.top
    }
}

fn space_labels(placed: &mut [PlacedMarker], scale: f32) {
    let height = MARKER_NUMBER_PT * scale;
    let gap = 3.0 * scale;
    let radius = |m: &PlacedMarker| marker_radius_pt(m.marked) * scale;
    let rings: Vec<_> = placed.iter().map(|m| (m.at, radius(m))).collect();
    let mut taken: Vec<LabelBox> = Vec::new();
    for (i, marker) in placed.iter_mut().enumerate() {
        let (at, r) = rings[i];
        let digits = marker.number.to_string().len() as f32;
        let width = DIGIT_WIDTH_PER_HEIGHT * height * digits;
        let spot = |side: [f32; 2], reach: f32| {
            let off = r + gap + reach * height;
            let left = match side[0] {
                x if x > 0.0 => at[0] + off,
                x if x < 0.0 => at[0] - off - width,
                _ => at[0] - width / 2.0,
            };
            let top = match side[1] {
                y if y > 0.0 => at[1] + off,
                y if y < 0.0 => at[1] - off - height,
                _ => at[1] - height / 2.0,
            };
            LabelBox {
                left,
                top,
                right: left + width,
                bottom: top + height,
            }
        };
        let clear = |b: &LabelBox| {
            let off_ring = |(c, ring): &([f32; 2], f32)| {
                let near = [c[0].clamp(b.left, b.right), c[1].clamp(b.top, b.bottom)];
                (near[0] - c[0]).hypot(near[1] - c[1]) > ring + 1.5 * scale
            };
            taken.iter().all(|o| b.apart(o))
                && rings
                    .iter()
                    .enumerate()
                    .all(|(j, ring)| j == i || off_ring(ring))
        };
        let spots = [0.0, 1.0, 2.0]
            .into_iter()
            .flat_map(|reach| LABEL_SIDES.map(|side| spot(side, reach)));
        let chosen = spots
            .into_iter()
            .find(clear)
            .unwrap_or_else(|| spot(LABEL_SIDES[0], 0.0));
        marker.label_bottom_left = [chosen.left, chosen.bottom];
        taken.push(chosen);
    }
}

const NUMBER_HOLD_SECONDS: f32 = 0.5;

#[derive(Clone, Copy)]
struct Sighting {
    frame: usize,
    slot: usize,
    offset: [f32; 2],
}

fn sightings_of(frames: &[Vec<PlacedMarker>], number: usize) -> Vec<Sighting> {
    frames
        .iter()
        .enumerate()
        .filter_map(|(frame, markers)| {
            let slot = markers.iter().position(|m| m.number == number)?;
            let m = &markers[slot];
            Some(Sighting {
                frame,
                slot,
                offset: [
                    m.label_bottom_left[0] - m.at[0],
                    m.label_bottom_left[1] - m.at[1],
                ],
            })
        })
        .collect()
}

fn same_side(a: [f32; 2], b: [f32; 2]) -> bool {
    (a[0] - b[0]).abs() < 0.5 && (a[1] - b[1]).abs() < 0.5
}

fn first_change(sightings: &[Sighting]) -> Option<usize> {
    let n = sightings.len();
    (0..n).find(|&k| !same_side(sightings[k].offset, sightings[(k + n - 1) % n].offset))
}

fn runs_on_one_side(sightings: &[Sighting]) -> Vec<std::ops::Range<usize>> {
    let mut runs: Vec<std::ops::Range<usize>> = Vec::new();
    for (k, here) in sightings.iter().enumerate() {
        match runs.last_mut() {
            Some(run) if same_side(sightings[run.start].offset, here.offset) => run.end += 1,
            _ => runs.push(k..k + 1),
        }
    }
    runs
}

fn steady_labels(frames: &mut [Vec<PlacedMarker>], hold: usize) {
    let numbers: std::collections::BTreeSet<_> =
        frames.iter().flatten().map(|m| m.number).collect();
    for number in numbers {
        let mut sightings = sightings_of(frames, number);
        let Some(first) = first_change(&sightings) else {
            continue;
        };
        sightings.rotate_left(first);
        let mut runs = runs_on_one_side(&sightings);
        let Some(longest) = (0..runs.len()).max_by_key(|&r| runs[r].len()) else {
            continue;
        };
        runs.rotate_left(longest);
        let mut held = sightings[runs[0].start].offset;
        for run in &runs[1..] {
            if run.len() >= hold {
                held = sightings[run.start].offset;
                continue;
            }
            for sighting in &sightings[run.start..run.end] {
                let m = &mut frames[sighting.frame][sighting.slot];
                m.label_bottom_left = [m.at[0] + held[0], m.at[1] + held[1]];
            }
        }
    }
}

fn draw_markers(img: &mut image::RgbaImage, markers: &[PlacedMarker], scale: f32) {
    if markers.is_empty() {
        return;
    }
    let Ok(font) = FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT) else {
        log::warn!("the built-in font did not load; the image has no markers");
        return;
    };
    let text = scale_for(&font, MARKER_NUMBER_PT * scale);
    let line = line_height(&font, text);
    for m in markers {
        let r = marker_radius_pt(m.marked) * scale;
        let opacity = if m.behind { BEHIND_OPACITY } else { 1.0 };
        let alpha = (opacity * 255.0).round() as u8;
        draw_ring(img, m.at, r + scale, 3.0 * scale, [0, 0, 0], opacity);
        draw_ring(img, m.at, r, 2.0 * scale, [255, 255, 255], opacity);
        let number = m.number.to_string();
        let at = (m.label_bottom_left[0], m.label_bottom_left[1] - line);
        for [dx, dy] in [[-1.0, 0.0], [1.0, 0.0], [0.0, -1.0], [0.0, 1.0]] {
            let shifted = (at.0 + dx * scale, at.1 + dy * scale);
            draw_text_alpha(img, &font, text, shifted, &number, [0, 0, 0], alpha);
        }
        draw_text_alpha(img, &font, text, at, &number, [255, 255, 255], alpha);
    }
}

fn draw_ring(
    img: &mut image::RgbaImage,
    centre: [f32; 2],
    radius: f32,
    width: f32,
    color: [u8; 3],
    opacity: f32,
) {
    let outer = radius + width / 2.0 + 1.0;
    let [x0, y0] = [centre[0] - outer, centre[1] - outer].map(|v| v.floor() as i64);
    let [x1, y1] = [centre[0] + outer, centre[1] + outer].map(|v| v.ceil() as i64);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let d = ((x as f32 + 0.5 - centre[0]).powi(2) + (y as f32 + 0.5 - centre[1]).powi(2))
                .sqrt();
            let coverage = (width / 2.0 + 0.5 - (d - radius).abs()).clamp(0.0, 1.0) * opacity;
            blend_pixel(img, x, y, color, (coverage * 255.0).round() as u8);
        }
    }
}

impl ExportState {
    pub fn can_draw(&self, kind: ExportKind) -> Result<(), Refusal> {
        let spec = kind.spec();
        let Some(run) = &self.run else {
            return Err(Refusal::NotCompared);
        };
        if self.stale {
            return Err(Refusal::Stale);
        }
        let unavailable = run.comparisons.unavailable(run.active);
        if let Some(reason) = unavailable.filter(|_| spec.needs_active_fit) {
            return Err(Refusal::FitUnavailable {
                fit: run.active,
                reason: reason.to_string(),
            });
        }
        if spec.needs_renderer && self.view_px.contains(&0) {
            return Err(Refusal::NoView);
        }
        if spec.needs_renderer && !self.gpu {
            return Err(Refusal::NoGpu);
        }
        Ok(())
    }

    pub fn png(&self) -> Option<[u32; 2]> {
        self.size.resolve(self.view_px, self.max_side)
    }

    fn target(&self) -> (String, Option<PathBuf>) {
        match &self.run {
            Some(run) => (
                default_name(&run.wt.path, &run.ko.path),
                run.wt.path.parent().map(PathBuf::from),
            ),
            None => ("compare".to_string(), None),
        }
    }

    pub fn csv(&self) -> Option<CsvRequest> {
        self.can_draw(ExportKind::Csv).ok()?;
        let Run {
            wt,
            ko,
            names: run_names,
            comparisons: c,
            units,
            active,
            ..
        } = self.run.as_ref()?;
        Some(CsvRequest {
            rows: c.rows.clone(),
            header: CsvHeader {
                version: env!("CARGO_PKG_VERSION"),
                timestamp_utc: iso8601_utc(self.now),
                names: [Role::Wt, Role::Ko].map(|role| run_names.of(role).to_string()),
                wt_path: object_path_label(wt),
                ko_path: object_path_label(ko),
                active_fit: *active,
                nudged: c.key.nudged,
                unavailable: PerFit::from_fn(|kind| c.unavailable(kind).map(String::from)),
                wt_scene: wt.scene.as_ref().map(|s| s.summary()),
                ko_scene: ko.scene.as_ref().map(|s| s.summary()),
                voxel: c.key.voxel,
                units: units.clone(),
            },
        })
    }

    pub fn stl(&self) -> Option<StlRequest> {
        self.can_draw(ExportKind::Stl).ok()?;
        let run = self.run.as_ref()?;
        let nested = match &run.nested {
            Some(surfaces) => NestedSource::Ready(Arc::clone(surfaces)),
            None => NestedSource::Compute {
                comparisons: Arc::clone(&run.comparisons),
                fit: run.active,
            },
        };
        Some(StlRequest {
            ko: Arc::clone(&run.ko),
            total_pose: run.pose,
            fit: run.active,
            nested,
        })
    }

    fn plan_sized(
        &self,
        kind: ExportKind,
        size: [u32; 2],
        shrink: f32,
        camera: Option<OrbitCamera>,
    ) -> Option<FigurePlan> {
        self.can_draw(kind).ok()?;
        let run = self.run.as_ref()?;
        let full = self.png()?;
        let solid = |key, model, swatch| LayerDraw {
            key,
            model,
            style: Style::Swatch(swatch),
            opacity: 1.0,
        };
        let view = &run.view;
        let camera = camera.unwrap_or(view.camera);
        let annotation_scale = self.size.annotation_scale(full) * shrink;
        let bar_for = |camera: &OrbitCamera, px: [u32; 2]| {
            let px = px.map(|v| v as f32);
            let width_pt = px[0] / annotation_scale;
            view.scale_bar
                .then(|| {
                    let per_unit = camera.pixels_per_unit(px);
                    scale_bar(per_unit, width_pt, annotation_scale, &run.units)
                })
                .flatten()
        };
        let caption = view.caption.clone();
        let mut letter = None;
        let tiles = match kind {
            ExportKind::Png | ExportKind::Movie => None,
            ExportKind::Figure => {
                let tile = figure_layout(size).wt.size();
                let camera = pair_camera(&run.view.camera, &run.wt, &run.ko, &run.pose, tile);
                letter = Some(SCENE_PANEL_LETTER);
                Some(Tiles {
                    camera,
                    wt: solid(LayerKey::Wt, Mat4::IDENTITY, Swatch::Wt),
                    ko: solid(LayerKey::Ko, run.pose.to_mat4(), Swatch::Ko),
                    wt_label: format!(
                        "{WT_PANEL_LETTER}{PANEL_LETTER_GAP}{}",
                        run.names.of(Role::Wt)
                    ),
                    ko_label: format!(
                        "{KO_PANEL_LETTER}{PANEL_LETTER_GAP}{}",
                        ko_tile_label(run.names.of(Role::Ko), run.active, run.pose.scale)
                    ),
                    scale_bar: bar_for(&camera, tile),
                })
            }
            ExportKind::Csv | ExportKind::Stl => return None,
        };
        Some(FigurePlan {
            camera,
            background: view.background,
            pixels_per_point: view.pixels_per_point,
            shrink,
            view: Shot {
                size_px: size,
                layers: view.layers.clone(),
                strands: view.strands,
            },
            annotations: Annotations {
                caption,
                letter,
                bar: view.bar.clone(),
                key: view.key.clone(),
                orientation: view.orientation,
                annotation_px_per_pt: annotation_scale,
                ink: Ink::on(view.background),
                markers: place_markers(
                    &view.markers,
                    &camera,
                    size.map(|v| v as f32),
                    annotation_scale,
                ),
                scale_bar: bar_for(&camera, size),
            },
            tiles,
        })
    }
}

pub struct Synced(ExportState);

impl std::ops::Deref for Synced {
    type Target = ExportState;

    fn deref(&self) -> &ExportState {
        &self.0
    }
}

impl Synced {
    pub fn plan(&self, kind: ExportKind) -> Option<FigurePlan> {
        self.plan_sized(kind, self.png()?, 1.0, None)
    }

    pub fn movie(&self) -> Option<MoviePlan> {
        self.can_draw(ExportKind::Movie).ok()?;
        let run = self.run.as_ref()?;
        let (size, shrink) = movie_size(self.png()?);
        let mut camera = run.view.camera;
        if let Some((lo, hi)) = pair_bounds(&run.wt, &run.ko, &run.pose) {
            camera.fit_bounds(lo, hi);
        }
        Some(MoviePlan {
            turn: self.movie_turn,
            plan: self.plan_sized(ExportKind::Movie, size, shrink, Some(camera))?,
            markers: run.view.markers.clone(),
        })
    }

    fn work(&self, kind: ExportKind, gpu: Option<Gpu<'_>>) -> Option<Work> {
        match kind {
            ExportKind::Movie => {
                let (rs, scene) = gpu?;
                let frames = self.movie()?.render(rs, scene)?;
                Some(Work::Movie(frames))
            }
            ExportKind::Csv => self.csv().map(Work::Csv),
            ExportKind::Stl => self.stl().map(Work::Stl),
            ExportKind::Png | ExportKind::Figure => {
                let (rs, scene) = gpu?;
                let picture = self.plan(kind)?.render(rs, scene)?;
                Some(Work::Png(Box::new(picture)))
            }
        }
    }
}

impl CompareApp {
    pub(super) fn synced_export_state(&mut self, rs: Option<&egui_wgpu::RenderState>) -> Synced {
        if let Some(rs) = rs {
            self.sync_gpu(rs);
        }
        Synced(self.export_state(rs))
    }
}

pub type Gpu<'a> = (&'a egui_wgpu::RenderState, &'a mut SceneRenderer);

fn object_path_label(p: &Prepared) -> String {
    let path = p.path.display().to_string();
    match &p.region {
        Some(region) => format!("{path} (region {})", display_name(region)),
        None => path,
    }
}

struct KindSpec {
    needs_active_fit: bool,
    needs_renderer: bool,
    dialog_title: &'static str,
    filter: FileFilter,
    name_suffix: &'static str,
    fix_path: fn(PathBuf) -> PathBuf,
    failure: &'static str,
}

impl ExportKind {
    const ALL: [ExportKind; 5] = [
        ExportKind::Csv,
        ExportKind::Stl,
        ExportKind::Png,
        ExportKind::Figure,
        ExportKind::Movie,
    ];

    fn index(self) -> usize {
        self as usize
    }

    fn spec(self) -> KindSpec {
        match self {
            ExportKind::Csv => KindSpec {
                needs_active_fit: false,
                needs_renderer: false,
                dialog_title: "Save numbers",
                filter: FileFilter {
                    name: "CSV",
                    extension: "csv",
                },
                name_suffix: "",
                fix_path: |path| with_extension(path, "csv"),
                failure: "Could not gather the numbers: the results were not ready. Wait \
                          for Numbers to finish, then save again.",
            },
            ExportKind::Stl => KindSpec {
                needs_active_fit: true,
                needs_renderer: false,
                dialog_title: "Save meshes (base name)",
                filter: FileFilter {
                    name: "STL",
                    extension: "stl",
                },
                name_suffix: "",
                fix_path: stl_base,
                failure: "Could not gather the meshes: the results were not ready. Wait for \
                          Numbers to finish, then save again.",
            },
            ExportKind::Png => KindSpec {
                needs_active_fit: true,
                needs_renderer: true,
                dialog_title: "Save 3D view",
                filter: FileFilter {
                    name: "PNG",
                    extension: "png",
                },
                name_suffix: "",
                fix_path: |path| with_extension(path, "png"),
                failure: RENDER_FAILURE,
            },
            ExportKind::Movie => KindSpec {
                needs_active_fit: true,
                needs_renderer: true,
                dialog_title: "Save movie",
                filter: FileFilter {
                    name: "MP4",
                    extension: "mp4",
                },
                name_suffix: "_turntable",
                fix_path: |path| with_extension(path, "mp4"),
                failure: RENDER_FAILURE,
            },
            ExportKind::Figure => KindSpec {
                needs_active_fit: true,
                needs_renderer: true,
                dialog_title: "Save figure panel",
                filter: FileFilter {
                    name: "PNG",
                    extension: "png",
                },
                name_suffix: "_figure",
                fix_path: |path| with_extension(path, "png"),
                failure: RENDER_FAILURE,
            },
        }
    }
}

pub const RENDER_FAILURE: &str = "Could not draw the picture: the 3D view had no room, or the \
                                  graphics device did not answer. Make the window larger or \
                                  choose a PNG size, then save again; if it fails again, \
                                  restart Phenomesh.";

pub const INTERNAL_FAILURE: &str = "The save stopped on an internal error, so the file may be \
                                    missing or incomplete. Save again; if it fails again, \
                                    restart Phenomesh.";

enum Work {
    Csv(CsvRequest),
    Stl(StlRequest),
    Png(Box<Picture>),
    Movie(MovieFrames),
}

impl Work {
    fn write(self, path: &Path) -> anyhow::Result<String> {
        match self {
            Work::Csv(request) => request.write(path),
            Work::Stl(request) => request.write(path),
            Work::Png(picture) => save_png(picture.compose(), path),
            Work::Movie(movie) => {
                write_mp4(movie, path)?;
                Ok(format!("Saved {}", file_name(path)))
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Cancelled,
    Saved { message: String, folder: PathBuf },
    Failed(String),
}

pub struct Exports {
    tx: Sender<(ExportKind, Outcome)>,
    rx: Receiver<(ExportKind, Outcome)>,
    busy: [bool; ExportKind::ALL.len()],
    pub status: Option<Outcome>,
}

impl Default for Exports {
    fn default() -> Self {
        let (tx, rx) = channel();
        Exports {
            tx,
            rx,
            busy: [false; ExportKind::ALL.len()],
            status: None,
        }
    }
}

impl Exports {
    pub fn readiness(&self, kind: ExportKind, state: &ExportState) -> Result<(), Refusal> {
        state.can_draw(kind)?;
        if self.is_busy(kind) {
            return Err(Refusal::Busy);
        }
        Ok(())
    }

    pub fn is_busy(&self, kind: ExportKind) -> bool {
        self.busy[kind.index()]
    }

    pub fn any_busy(&self) -> bool {
        self.busy.contains(&true)
    }

    pub fn poll(&mut self) -> bool {
        let mut news = false;
        while let Ok((kind, outcome)) = self.rx.try_recv() {
            self.busy[kind.index()] = false;
            if outcome != Outcome::Cancelled {
                self.status = Some(outcome);
                news = true;
            }
        }
        news
    }

    pub fn save(
        &mut self,
        kind: ExportKind,
        state: &Synced,
        gpu: Option<Gpu<'_>>,
        dialogs: FileDialogs,
        wake: impl FnOnce() + Send + 'static,
    ) {
        if self.readiness(kind, state).is_err() {
            return;
        }
        let spec = kind.spec();
        let Some(work) = state.work(kind, gpu) else {
            self.status = Some(Outcome::Failed(spec.failure.to_string()));
            return;
        };
        let (name, dir) = state.target();
        let name = format!("{name}{}", spec.name_suffix);
        self.spawn(
            kind,
            wake,
            move || dialogs.save_blocking(spec.dialog_title, spec.filter, &name, dir),
            move |path| work.write(&(spec.fix_path)(path)),
        );
    }

    fn spawn(
        &mut self,
        kind: ExportKind,
        wake: impl FnOnce() + Send + 'static,
        pick: impl FnOnce() -> Option<PathBuf> + Send + 'static,
        work: impl FnOnce(PathBuf) -> anyhow::Result<String> + Send + 'static,
    ) {
        if std::mem::replace(&mut self.busy[kind.index()], true) {
            return;
        }
        self.status = None;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match pick() {
                None => Outcome::Cancelled,
                Some(path) => {
                    let folder = path.parent().map(PathBuf::from).unwrap_or_default();
                    let name = file_name(&path);
                    match work(path) {
                        Ok(message) => Outcome::Saved {
                            message: format!("{message} in {}", folder_label(&folder)),
                            folder,
                        },
                        Err(e) => Outcome::Failed(save_error(&name, &folder, &e)),
                    }
                }
            }));
            let outcome = run.unwrap_or_else(|_| Outcome::Failed(INTERNAL_FAILURE.into()));
            let _ = tx.send((kind, outcome));
            wake();
        });
    }
}

const LABEL_PT: f32 = 15.0;
const TICK_PT: f32 = 12.0;
const NOTE_PT: f32 = 11.0;
const NOTE_WRAP_PT: f32 = 190.0;
const MARGIN_PT: f32 = 12.0;
const PAD_PT: f32 = 8.0;
const BAR_WIDTH_PT: f32 = 16.0;
const TEXT_GAP_PT: f32 = 6.0;
const NOTCH_PT: f32 = 4.0;
const TEXT_INSET_X_PT: f32 = 12.0;
const TEXT_INSET_Y_PT: f32 = 10.0;
const LETTER_GAP_PT: f32 = 4.0;
const LABEL_GRAY: [u8; 3] = [225, 225, 225];
const PANEL_ALPHA: u8 = 150;

pub(crate) fn bar_rect(img_h: u32, scale: f32) -> PanelRect {
    let height = bar_height(img_h as f32, scale);
    let corner = (MARGIN_PT + PAD_PT) * scale;
    PanelRect {
        x: corner as u32,
        y: corner as u32,
        w: (BAR_WIDTH_PT * scale) as u32,
        h: height as u32,
    }
}

pub fn overlay(img: &mut image::RgbaImage, caption: &str, bar: Option<ColorBar>, scale: f32) {
    overlay_in(img, caption, None, bar, None, scale, Ink::ON_DARK);
}

fn overlay_in(
    img: &mut image::RgbaImage,
    caption: &str,
    letter: Option<&str>,
    bar: Option<ColorBar>,
    key: Option<&SwatchKey>,
    scale: f32,
    ink: Ink,
) {
    let Ok(font) = FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT) else {
        log::warn!("the built-in font did not load; the screenshot has no annotations");
        return;
    };
    let text = scale_for(&font, LABEL_PT * scale);
    let line = line_height(&font, text);
    let (x, inset) = (TEXT_INSET_X_PT * scale, TEXT_INSET_Y_PT * scale);
    let note = bar.as_ref().and_then(|bar| bar.note.as_deref());
    let (panel_note, foot_note) = if legend_is_compact(img.width() as f32 / scale) {
        (None, note)
    } else {
        (note, None)
    };
    draw_foot(img, &font, caption, foot_note, scale, ink);
    let mut legend_drop = 0.0;
    if let Some(letter) = letter {
        draw_text(img, &font, text, (x, inset), letter, ink.text);
        legend_drop = (inset + line + LETTER_GAP_PT * scale - MARGIN_PT * scale).max(0.0);
    }
    if let Some(bar) = &bar {
        draw_color_bar(img, &font, bar, panel_note, scale, ink, legend_drop);
    }
    if let Some(key) = key {
        draw_swatch_key(img, &font, key, scale, ink, legend_drop);
    }
}

fn draw_foot(
    img: &mut image::RgbaImage,
    font: &FontRef<'_>,
    caption: &str,
    note: Option<&str>,
    scale: f32,
    ink: Ink,
) {
    let text = scale_for(font, LABEL_PT * scale);
    let line = line_height(font, text);
    let (x, inset) = (TEXT_INSET_X_PT * scale, TEXT_INSET_Y_PT * scale);
    let width_pt = img.width() as f32 / scale;
    let lines = caption_lines(caption, width_pt);
    let caption_top = img.height() as f32 - inset - line * lines.len() as f32;
    let mut y = caption_top;
    for l in lines {
        draw_text(img, font, text, (x, y), &l, ink.text);
        y += line;
    }
    let Some(note) = note else {
        return;
    };
    let size = scale_for(font, FOOT_NOTE_PT * scale);
    let note_line = line_height(font, size);
    let lines = foot_note_lines(note, width_pt);
    let mut y = caption_top - FOOT_NOTE_GAP_PT * scale - note_line * lines.len() as f32;
    for l in lines {
        draw_text(img, font, size, (x, y), &l, ink.text);
        y += note_line;
    }
}

fn draw_swatch_key(
    img: &mut image::RgbaImage,
    font: &FontRef<'_>,
    key: &SwatchKey,
    scale: f32,
    ink: Ink,
    legend_drop: f32,
) {
    let text = scale_for(font, TICK_PT * scale);
    let [margin, pad, gap, swatch, row_gap] = [
        MARGIN_PT,
        PAD_PT,
        TEXT_GAP_PT,
        KEY_SWATCH_PT,
        KEY_ROW_GAP_PT,
    ]
    .map(|v| v * scale);
    let line_h = line_height(font, text);
    let room = (NOTE_WRAP_PT * scale).min(img.width() as f32 - 2.0 * (margin + pad) - swatch - gap);
    let rows: Vec<Vec<String>> = key
        .entries
        .iter()
        .map(|e| wrap_text(font, text, &e.label, room.max(1.0)))
        .collect();
    let row_h = |lines: &Vec<String>| (lines.len() as f32 * line_h).max(swatch);
    let text_w = rows
        .iter()
        .flatten()
        .map(|l| text_width(font, text, l))
        .fold(0.0, f32::max);
    let gaps = (rows.len() as f32 - 1.0).max(0.0) * row_gap;
    let size = (
        pad + swatch + gap + text_w + pad,
        pad + rows.iter().map(row_h).sum::<f32>() + gaps + pad,
    );
    fill_blended(
        img,
        (margin as i64, (margin + legend_drop) as i64),
        (size.0.ceil() as i64, size.1.ceil() as i64),
        ink.panel,
        PANEL_ALPHA,
    );
    let mut top = margin + legend_drop + pad;
    for (entry, lines) in key.entries.iter().zip(&rows) {
        let first = line_h.max(swatch);
        fill_blended(
            img,
            (
                (margin + pad).round() as i64,
                (top + (first - swatch) * 0.5).round() as i64,
            ),
            (swatch.round() as i64, swatch.round() as i64),
            entry.rgb,
            255,
        );
        if let Some(cross) = entry.cross {
            let [long, thick] = KEY_CROSS.map(|share| (share * swatch).round().max(1.0));
            let centre = (
                margin + pad + swatch * 0.5,
                top + (first - swatch) * 0.5 + swatch * 0.5,
            );
            for (w, h) in [(long, thick), (thick, long)] {
                fill_blended(
                    img,
                    (
                        (centre.0 - w * 0.5).round() as i64,
                        (centre.1 - h * 0.5).round() as i64,
                    ),
                    (w as i64, h as i64),
                    cross,
                    255,
                );
            }
        }
        let x = margin + pad + swatch + gap;
        let mut y = top + (first - line_h) * 0.5;
        for l in lines {
            draw_text(img, font, text, (x, y), l, ink.text);
            y += line_h;
        }
        top += row_h(lines) + row_gap;
    }
}

fn room_beside_gizmo_pt(width_pt: f32) -> f32 {
    width_pt - 2.0 * TEXT_INSET_X_PT - (GIZMO_MARGIN_PT + GIZMO_SIZE_PT)
}

pub fn caption_lines(caption: &str, width_pt: f32) -> Vec<String> {
    label_lines(caption, room_beside_gizmo_pt(width_pt))
}

pub const FOOT_NOTE_PT: f32 = 12.0;
pub const FOOT_NOTE_GAP_PT: f32 = 2.0;

pub fn legend_is_compact(width_pt: f32) -> bool {
    width_pt < COMPACT_LEGEND_BELOW
}

const FOOT_NOTE_MAX_LINES: usize = 3;

pub fn foot_note_lines(note: &str, width_pt: f32) -> Vec<String> {
    let Ok(font) = FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT) else {
        return vec![note.to_string()];
    };
    let size = scale_for(&font, FOOT_NOTE_PT);
    let room = room_beside_gizmo_pt(width_pt).max(120.0);
    let mut lines = wrap_text(&font, size, note, room);
    if lines.len() > FOOT_NOTE_MAX_LINES {
        lines.truncate(FOOT_NOTE_MAX_LINES);
        let last = lines.last_mut().expect("at least one line");
        while !last.is_empty() && text_width(&font, size, &format!("{last}…")) > room {
            last.pop();
        }
        last.push('…');
    }
    lines
}

fn label_lines(text: &str, room_pt: f32) -> Vec<String> {
    let Ok(font) = FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT) else {
        return vec![text.to_string()];
    };
    let size = scale_for(&font, LABEL_PT);
    let fits = |text: &str| text_width(&font, size, text) <= room_pt;
    if fits(text) {
        return vec![text.to_string()];
    }
    text.split(" · ")
        .flat_map(|part| match fits(part) {
            true => vec![part.to_string()],
            false => wrap_text(&font, size, part, room_pt),
        })
        .collect()
}

pub fn label(img: &mut image::RgbaImage, text: &str, scale: f32) {
    label_in(img, text, scale, Ink::ON_DARK, 0.0);
}

fn label_in(img: &mut image::RgbaImage, text: &str, scale: f32, ink: Ink, reserve_pt: f32) {
    let Ok(font) = FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT) else {
        log::warn!("the built-in font did not load; the figure has no labels");
        return;
    };
    let size = scale_for(&font, LABEL_PT * scale);
    let line = line_height(&font, size);
    let x = TEXT_INSET_X_PT * scale;
    let mut y = TEXT_INSET_Y_PT * scale;
    let room = (img.width() as f32 / scale - 2.0 * TEXT_INSET_X_PT - reserve_pt).max(1.0);
    let fit = ((img.height() as f32 - 2.0 * y) / line).floor().max(1.0) as usize;
    let mut lines = label_lines(text, room);
    if lines.len() > fit {
        lines.truncate(fit);
        let last = lines.last_mut().expect("at least one line");
        while !last.is_empty() && text_width(&font, size, &format!("{last}…")) > room * scale {
            last.pop();
        }
        last.push('…');
    }
    for l in lines {
        draw_text(img, &font, size, (x, y), &l, ink.text);
        y += line;
    }
}

pub fn draw_orientation(img: &mut image::RgbaImage, orientation: &Orientation, scale: f32) {
    draw_orientation_in(img, orientation, scale, Ink::ON_DARK);
}

fn draw_orientation_in(
    img: &mut image::RgbaImage,
    orientation: &Orientation,
    scale: f32,
    ink: Ink,
) {
    let Ok(font) = FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT) else {
        log::warn!("the built-in font did not load; the image has no orientation gizmo");
        return;
    };
    let corner = Vec2::new(img.width() as f32, img.height() as f32);
    let centre = gizmo_centre(corner, scale);
    for mark in orientation.marks(centre, scale) {
        match mark {
            Mark::Line {
                from,
                to,
                width,
                alpha,
            } => draw_line(img, from, to, width, ink.gizmo_line, alpha),
            Mark::Label {
                at,
                text,
                size,
                outline,
                alpha,
            } => {
                let scale = scale_for(&font, size);
                let top_left = egui_centre_origin(&font, scale, text, at);
                for (dx, dy) in OUTLINE_OFFSETS {
                    let at = (top_left.0 + dx * outline, top_left.1 + dy * outline);
                    draw_text_alpha(img, &font, scale, at, text, ink.gizmo_outline, alpha);
                }
                draw_text_alpha(img, &font, scale, top_left, text, ink.gizmo_fill, alpha);
            }
        }
    }
}

fn egui_centre_origin(font: &FontRef<'_>, scale: PxScale, text: &str, at: Vec2) -> (f32, f32) {
    (
        at.x - 0.5 * text_width(font, scale, text),
        at.y - 0.5 * line_height(font, scale),
    )
}

fn draw_line(
    img: &mut image::RgbaImage,
    from: Vec2,
    to: Vec2,
    width: f32,
    color: [u8; 3],
    alpha: u8,
) {
    let half = 0.5 * width;
    let pad = half + 1.0;
    let (lo, hi) = (
        from.min(to) - Vec2::splat(pad),
        from.max(to) + Vec2::splat(pad),
    );
    let d = to - from;
    let len2 = d.length_squared();
    for y in lo.y.floor() as i64..hi.y.ceil() as i64 {
        for x in lo.x.floor() as i64..hi.x.ceil() as i64 {
            let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
            let t = if len2 > 0.0 {
                ((p - from).dot(d) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let coverage = (half + 0.5 - p.distance(from + d * t)).clamp(0.0, 1.0);
            blend_pixel(
                img,
                x,
                y,
                color,
                (coverage * f32::from(alpha)).round() as u8,
            );
        }
    }
}

fn draw_color_bar(
    img: &mut image::RgbaImage,
    font: &FontRef<'_>,
    bar: &ColorBar,
    note: Option<&str>,
    scale: f32,
    ink: Ink,
    legend_drop: f32,
) {
    let tick_scale = scale_for(font, TICK_PT * scale);
    let note_scale = scale_for(font, NOTE_PT * scale);
    let [margin, pad, bar_width, gap] =
        [MARGIN_PT, PAD_PT, BAR_WIDTH_PT, TEXT_GAP_PT].map(|v| v * scale);
    let PanelRect {
        x: bx,
        y: by,
        w: bw,
        h: bh,
    } = bar_rect(img.height(), scale);
    let by = by + legend_drop as u32;
    let ticks = bar.ticks();
    let label_width = ticks
        .iter()
        .map(|(_, t)| text_width(font, tick_scale, t))
        .fold(0.0, f32::max);
    let note_wrap = (bar_width + gap + label_width).max(NOTE_WRAP_PT * scale);
    let note_lines = note
        .map(|n| wrap_text(font, note_scale, n, note_wrap))
        .unwrap_or_default();
    let note_line_h = line_height(font, note_scale);
    let note_h = note_lines.len() as f32 * note_line_h;
    let note_w = note_lines
        .iter()
        .map(|l| text_width(font, note_scale, l))
        .fold(0.0, f32::max);

    let panel_w = (pad + bar_width + gap + label_width + pad).max(note_w + 2.0 * pad);
    let mut panel_h = pad + bh as f32 + pad;
    if !note_lines.is_empty() {
        panel_h += note_h + pad;
    }
    fill_blended(
        img,
        (margin as i64, (margin + legend_drop) as i64),
        (panel_w.ceil() as i64, panel_h.ceil() as i64),
        ink.panel,
        PANEL_ALPHA,
    );

    for row in 0..bh {
        let f = 1.0 - (row as f32 + 0.5) / bh as f32;
        let c = bar.lut[(f * 255.0).round() as usize];
        for col in 0..bw {
            blend_pixel(
                img,
                i64::from(bx + col),
                i64::from(by + row),
                [c[0], c[1], c[2]],
                255,
            );
        }
    }
    let line_h = line_height(font, tick_scale);
    let notch = (NOTCH_PT * scale).round() as i64;
    for (f, text) in ticks {
        let y = (by + bh) as f32 - f * bh as f32;
        let top = (y - line_h * 0.5).clamp(by as f32, (by + bh) as f32 - line_h);
        let notch_y = y.round() as i64;
        for dx in 0..notch {
            blend_pixel(
                img,
                i64::from(bx + bw) - notch + dx,
                notch_y,
                [20, 20, 20],
                255,
            );
        }
        let x = (bx + bw) as f32 + gap;
        draw_text(img, font, tick_scale, (x, top), &text, ink.text);
    }
    let mut y = (by + bh) as f32 + pad;
    for l in note_lines {
        draw_text(img, font, note_scale, (margin + pad, y), &l, ink.text);
        y += note_line_h;
    }
}

/// The scale at which one em is `size` pixels (egui's font sizes are em sizes).
fn scale_for(font: &FontRef<'_>, size: f32) -> PxScale {
    let per_em = font.units_per_em().unwrap_or(1000.0);
    PxScale::from(size * font.height_unscaled() / per_em)
}

fn line_height(font: &FontRef<'_>, scale: PxScale) -> f32 {
    font.as_scaled(scale).height()
}

fn text_width(font: &FontRef<'_>, scale: PxScale, text: &str) -> f32 {
    let scaled = font.as_scaled(scale);
    let mut width = 0.0;
    let mut previous = None;
    for c in text.chars() {
        let id = scaled.glyph_id(c);
        if let Some(p) = previous {
            width += scaled.kern(p, id);
        }
        width += scaled.h_advance(id);
        previous = Some(id);
    }
    width
}

fn wrap_text(font: &FontRef<'_>, scale: PxScale, text: &str, max_width: f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        for piece in word_pieces(font, scale, word, max_width) {
            match lines.last_mut() {
                Some(last) if text_width(font, scale, &format!("{last} {piece}")) <= max_width => {
                    last.push(' ');
                    last.push_str(&piece);
                }
                _ => lines.push(piece),
            }
        }
    }
    lines
}

fn word_pieces(font: &FontRef<'_>, scale: PxScale, word: &str, max_width: f32) -> Vec<String> {
    let mut pieces: Vec<String> = Vec::new();
    let mut current = String::new();
    for c in word.chars() {
        current.push(c);
        if text_width(font, scale, &current) > max_width && current.chars().count() > 1 {
            current.pop();
            pieces.push(std::mem::take(&mut current));
            current.push(c);
        }
    }
    pieces.push(current);
    pieces
}

pub fn unprintable(text: &str) -> Vec<char> {
    let Ok(font) = FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT) else {
        return Vec::new();
    };
    let mut missing: Vec<char> = text
        .chars()
        .filter(|c| !c.is_whitespace() && font.glyph_id(*c).0 == 0)
        .collect();
    missing.dedup();
    missing
}

fn draw_text(
    img: &mut image::RgbaImage,
    font: &FontRef<'_>,
    scale: PxScale,
    at: (f32, f32),
    text: &str,
    color: [u8; 3],
) {
    draw_text_alpha(img, font, scale, at, text, color, 255);
}

fn draw_text_alpha(
    img: &mut image::RgbaImage,
    font: &FontRef<'_>,
    scale: PxScale,
    at: (f32, f32),
    text: &str,
    color: [u8; 3],
    alpha: u8,
) {
    let scaled = font.as_scaled(scale);
    let baseline = at.1 + scaled.ascent();
    let mut caret = at.0;
    let mut previous = None;
    for c in text.chars() {
        let id = scaled.glyph_id(c);
        if let Some(p) = previous {
            caret += scaled.kern(p, id);
        }
        let glyph = id.with_scale_and_position(scale, point(caret, baseline));
        caret += scaled.h_advance(id);
        previous = Some(id);
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, coverage| {
                let x = bounds.min.x as i64 + i64::from(gx);
                let y = bounds.min.y as i64 + i64::from(gy);
                blend_pixel(
                    img,
                    x,
                    y,
                    color,
                    (coverage.clamp(0.0, 1.0) * f32::from(alpha)).round() as u8,
                );
            });
        }
    }
}

fn blend_pixel(img: &mut image::RgbaImage, x: i64, y: i64, color: [u8; 3], alpha: u8) {
    if alpha == 0 || x < 0 || y < 0 || x >= i64::from(img.width()) || y >= i64::from(img.height()) {
        return;
    }
    let px = img.get_pixel_mut(x as u32, y as u32);
    let a = u32::from(alpha);
    for (dst, src) in px.0.iter_mut().zip(color) {
        *dst = ((u32::from(src) * a + u32::from(*dst) * (255 - a) + 127) / 255) as u8;
    }
}

fn fill_blended(
    img: &mut image::RgbaImage,
    at: (i64, i64),
    size: (i64, i64),
    color: [u8; 3],
    a: u8,
) {
    for y in at.1..at.1 + size.1 {
        for x in at.0..at.0 + size.0 {
            blend_pixel(img, x, y, color, a);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::colormap::lut_diverging;
    use crate::app::palette::DivergingScale;

    const PRESET_SCALE: f32 = EXPORT_SCALE as f32;

    #[test]
    fn a_saved_folder_is_named_from_home() {
        let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
            return;
        };
        assert_eq!(folder_label(&home), "~");
        assert_eq!(folder_label(&home.join("Figures")), "~/Figures");
        assert_eq!(folder_label(Path::new("/elsewhere/x")), "/elsewhere/x");
    }

    #[test]
    fn small_pngs_warn_from_the_size_their_labels_stop_shrinking() {
        let size = |w, h| ExportSize::Custom(PngSize::new(w, h).unwrap());
        for (png, crowd) in [
            ([2400, 1350], false),
            ([1200, 675], false),
            ([1000, 600], true),
        ] {
            let s = size(png[0], png[1]);
            assert_eq!(s.labels_crowd(png), crowd, "{png:?}");
            assert_eq!(
                s.annotation_scale(png) <= 1.0,
                crowd || png == [1200, 675],
                "{png:?}"
            );
        }
        assert!(!ExportSize::MatchView.labels_crowd([400, 300]));
    }

    #[test]
    fn markers_are_placed_where_the_camera_sees_them_and_drawn_as_rings() {
        let camera = OrbitCamera::default();
        let towards_eye = (camera.eye() - camera.target).normalize();
        let marker = |position, outward, number| Marker {
            position,
            outward,
            number,
            marked: number == 2,
        };
        let markers = [
            marker(camera.target, towards_eye, 1),
            marker(camera.target, towards_eye, 2),
            marker(camera.target, -towards_eye, 3),
        ];
        let placed = place_markers(&markers, &camera, [400.0, 300.0], 1.0);
        assert_eq!(
            placed.len(),
            3,
            "every marker in front of the camera is placed"
        );
        let boxes: Vec<_> = placed
            .iter()
            .map(|m| {
                let [x, y] = m.label_bottom_left;
                [
                    x,
                    y - MARKER_NUMBER_PT,
                    x + DIGIT_WIDTH_PER_HEIGHT * MARKER_NUMBER_PT,
                    y,
                ]
            })
            .collect();
        for (i, a) in boxes.iter().enumerate() {
            for b in &boxes[i + 1..] {
                let apart = a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1];
                assert!(apart, "numbers print over each other: {boxes:?}");
            }
        }
        let alone = place_markers(&markers[..1], &camera, [400.0, 300.0], 1.0);
        let r = MARKER_RADIUS_PT;
        assert_eq!(
            alone[0].label_bottom_left,
            [alone[0].at[0] + r + 3.0, alone[0].at[1] - r - 3.0],
            "a marker on its own has its number above its right"
        );
        assert_eq!(
            placed.iter().map(|m| m.behind).collect::<Vec<_>>(),
            [false, false, true],
            "the far-side one is marked so"
        );
        assert!((placed[0].at[0] - 200.0).abs() < 0.5 && (placed[0].at[1] - 150.0).abs() < 0.5);
        assert!(placed[1].marked && !placed[0].marked);

        let mut img = image::RgbaImage::from_pixel(400, 300, image::Rgba([60, 60, 60, 255]));
        let scale = 2.0;
        draw_markers(&mut img, &placed[..1], scale);
        let r = MARKER_RADIUS_PT * scale;
        let on_ring = img.get_pixel((200.0 + r) as u32, 150);
        assert!(on_ring[0] > 200, "white on the ring: {on_ring:?}");
        let centre = img.get_pixel(200, 150);
        assert_eq!(centre[0], 60, "the spot itself stays visible: {centre:?}");

        let mut faded = image::RgbaImage::from_pixel(400, 300, image::Rgba([60, 60, 60, 255]));
        draw_markers(&mut faded, &placed[2..], scale);
        let behind = faded.get_pixel((200.0 + r) as u32, 150)[0];
        assert!(
            behind > 60 && behind < on_ring[0] - 60,
            "a far-side ring is faded: {behind}"
        );
    }

    #[test]
    fn stl_paths_name_the_fit() {
        let p = stl_paths(Path::new("/tmp/x/compare_a_vs_b"), FitKind::Scaled);
        assert_eq!(
            p[0],
            Path::new("/tmp/x/compare_a_vs_b_s2_aligned_scaled.stl")
        );
        assert_eq!(
            p[1],
            Path::new("/tmp/x/compare_a_vs_b_intersection_scaled.stl")
        );
        assert_eq!(p[2], Path::new("/tmp/x/compare_a_vs_b_union_scaled.stl"));
        let r = stl_paths(Path::new("b"), FitKind::Rigid);
        assert_eq!(r[0], Path::new("b_s2_aligned_rigid.stl"));
    }

    #[test]
    fn stl_paths_name_the_as_exported_fit() {
        let p = stl_paths(Path::new("/t/b"), FitKind::AsExported);
        assert!(p[0].ends_with("b_s2_aligned_as_exported.stl"), "{p:?}");
        assert!(p[2].ends_with("b_union_as_exported.stl"), "{p:?}");
    }

    fn black(w: u32, h: u32) -> image::RgbaImage {
        image::RgbaImage::from_pixel(w, h, image::Rgba([0, 0, 0, 255]))
    }

    fn changed(img: &image::RgbaImage, x: std::ops::Range<u32>, y: std::ops::Range<u32>) -> usize {
        y.flat_map(|y| x.clone().map(move |x| (x, y)))
            .filter(|&(x, y)| *img.get_pixel(x, y) != image::Rgba([0, 0, 0, 255]))
            .count()
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("phenomesh-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn names_follow_the_files() {
        assert_eq!(
            default_name(Path::new("/d/wt one.stl"), Path::new("/e/ko.STL")),
            "compare_wt one_vs_ko"
        );
        assert_eq!(stl_base(PathBuf::from("/d/out.stl")), Path::new("/d/out"));
        assert_eq!(stl_base(PathBuf::from("/d/out")), Path::new("/d/out"));
        assert_eq!(
            with_extension(PathBuf::from("/d/out"), "csv"),
            Path::new("/d/out.csv")
        );
        assert_eq!(
            with_extension(PathBuf::from("/d/out.txt"), "csv"),
            Path::new("/d/out.txt")
        );
    }

    fn wait(exports: &mut Exports, kind: ExportKind) {
        let start = std::time::Instant::now();
        while exports.is_busy(kind) {
            assert!(start.elapsed().as_secs() < 10, "export did not finish");
            exports.poll();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn a_save_that_panics_is_reported_and_frees_its_kind() {
        let mut exports = Exports::default();
        exports.spawn(
            ExportKind::Stl,
            || {},
            || Some(PathBuf::new()),
            |_| panic!("boom"),
        );
        wait(&mut exports, ExportKind::Stl);
        assert_eq!(
            exports.status,
            Some(Outcome::Failed(INTERNAL_FAILURE.into()))
        );
        assert!(!exports.any_busy());
    }

    #[test]
    fn stl_request_maps_ko_and_skips_an_empty_intersection() {
        use crate::compare::prepare_mesh;
        use crate::nested::{NestedSurfaces, Owner, UnionSurface};
        use crate::stl::read_stl;
        use crate::test_support::uv_sphere;
        use glam::Vec3;

        let sphere = uv_sphere(Vec3::ZERO, 10.0, 12, 24);
        let vertices = sphere.positions.len();
        let ko = Arc::new(prepare_mesh(PathBuf::from("ko.stl"), sphere.clone()).unwrap());
        let mut pose = crate::align::Similarity::IDENTITY;
        pose.translation = glam::DVec3::new(100.0, 0.0, 0.0);
        let request = StlRequest {
            ko,
            total_pose: pose,
            fit: FitKind::Rigid,
            nested: NestedSource::Ready(Arc::new(NestedSurfaces {
                intersection: crate::mesh::Mesh::default(),
                union: UnionSurface::new(sphere, vec![Owner::Shared; vertices]).unwrap(),
                flow: std::sync::Arc::new(crate::flow::FlowOutcome::Unavailable(String::new())),
                max_arc: 0.0,
            })),
        };
        let dir = tmp_dir("export-stl");
        let message = request.write(&dir.join("run")).unwrap();
        let paths = stl_paths(&dir.join("run"), FitKind::Rigid);
        assert!(paths[0].is_file() && paths[2].is_file());
        assert!(!paths[1].exists(), "no empty mesh is written");
        assert!(message.contains("intersection"), "{message}");
        let (lo, hi) = read_stl(&paths[0]).unwrap().bounds().unwrap();
        assert!(
            (lo.x - 90.0).abs() < 0.5 && (hi.x - 110.0).abs() < 0.5,
            "{lo} {hi}"
        );
        assert!(
            !message.contains("removed"),
            "nothing old to remove: {message}"
        );
    }

    #[test]
    fn a_skipped_empty_mesh_removes_its_outdated_file() {
        use crate::compare::prepare_mesh;
        use crate::nested::{NestedSurfaces, Owner, UnionSurface};
        use crate::test_support::uv_sphere;
        use glam::Vec3;

        let sphere = uv_sphere(Vec3::ZERO, 10.0, 12, 24);
        let vertices = sphere.positions.len();
        let request = StlRequest {
            ko: Arc::new(prepare_mesh(PathBuf::from("ko.stl"), sphere.clone()).unwrap()),
            total_pose: crate::align::Similarity::IDENTITY,
            fit: FitKind::Rigid,
            nested: NestedSource::Ready(Arc::new(NestedSurfaces {
                intersection: crate::mesh::Mesh::default(),
                union: UnionSurface::new(sphere, vec![Owner::Shared; vertices]).unwrap(),
                flow: std::sync::Arc::new(crate::flow::FlowOutcome::Unavailable(String::new())),
                max_arc: 0.0,
            })),
        };
        let dir = tmp_dir("export-stale");
        let base = dir.join("run");
        let paths = stl_paths(&base, FitKind::Rigid);
        std::fs::write(&paths[1], b"old intersection").unwrap();
        let other_fit = stl_paths(&base, FitKind::Scaled)[1].clone();
        let lookalike = dir.join("run_intersection_rigid.stl.bak");
        for keep in [&other_fit, &lookalike] {
            std::fs::write(keep, b"keep").unwrap();
        }

        let message = request.write(&base).unwrap();
        assert!(!paths[1].exists(), "the outdated intersection is gone");
        assert!(other_fit.is_file() && lookalike.is_file());
        assert!(
            message.contains("removed the outdated run_intersection_rigid.stl"),
            "{message}"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn screenshot_request_saves_an_annotated_png() {
        let dir = tmp_dir("export-png");
        let request = ScreenshotRequest {
            image: black(200, 100),
            annotations: Annotations {
                caption: fit_caption(FitKind::Scaled, 1.15, true),
                letter: None,
                bar: None,
                orientation: None,
                annotation_px_per_pt: PRESET_SCALE,
                key: None,
                ink: Ink::ON_DARK,
                markers: Vec::new(),
                scale_bar: None,
            },
        };
        let path = dir.join("shot.png");
        request.write(&path).unwrap();
        let back = image::open(&path).unwrap().to_rgba8();
        assert_eq!(back.dimensions(), (200, 100));
        assert!(changed(&back, 0..200, 50..100) > 20, "the label was drawn");
    }

    #[test]
    fn overlay_writes_label_pixels() {
        let mut img = black(400, 300);
        overlay(
            &mut img,
            &fit_caption(FitKind::Rigid, 1.0, false),
            None,
            PRESET_SCALE,
        );
        assert!(changed(&img, 0..200, 240..300) > 50, "the label shows");
        assert_eq!(changed(&img, 200..400, 0..150), 0, "top right untouched");
    }

    #[test]
    fn nudged_label_is_longer() {
        let mut plain = black(600, 200);
        overlay(
            &mut plain,
            &fit_caption(FitKind::Rigid, 1.0, false),
            None,
            PRESET_SCALE,
        );
        let mut nudged = black(600, 200);
        overlay(
            &mut nudged,
            &fit_caption(FitKind::Rigid, 1.0, true),
            None,
            PRESET_SCALE,
        );
        let right = |i: &image::RgbaImage| changed(i, 200..600, 120..200);
        assert!(
            right(&nudged) > right(&plain),
            "the (nudged) suffix is drawn"
        );
    }

    #[test]
    fn fit_captions_name_the_fit_its_scale_and_a_nudge() {
        assert_eq!(fit_caption(FitKind::Rigid, 1.0, false), "Rigid fit");
        assert_eq!(fit_caption(FitKind::Rigid, 1.0, true), "Rigid fit (nudged)");
        assert_eq!(
            fit_caption(FitKind::AsExported, 1.0, false),
            "As exported fit"
        );
        assert_eq!(
            fit_caption(FitKind::AsExported, 1.0, true),
            "As exported fit (nudged)"
        );
        assert_eq!(
            fit_caption(FitKind::Scaled, 1.15, false),
            "Scaled fit ×1.1500"
        );
        assert_eq!(
            fit_caption(FitKind::Scaled, 0.8712, true),
            "Scaled fit ×0.8712 (nudged)"
        );
    }

    #[test]
    fn the_aligned_tile_names_every_fit_but_rigid() {
        assert_eq!(ko_tile_label("Mutant", FitKind::Rigid, 1.0), "Mutant");
        assert_eq!(
            ko_tile_label("Mutant", FitKind::Scaled, 1.0415),
            "Mutant · scaled ×1.0415"
        );
        assert_eq!(
            ko_tile_label("Mutant", FitKind::AsExported, 1.0),
            "Mutant · as exported"
        );
    }

    #[test]
    fn characters_the_figure_font_lacks_are_named() {
        assert!(unprintable("Control Δ7 +/− Ünïcode").is_empty());
        assert_eq!(unprintable("Cre⁺ 🐭"), vec!['⁺', '🐭']);
    }

    #[test]
    fn caption_characters_exist_in_the_screenshot_font() {
        use crate::app::colormap::ThicknessMode;
        use crate::app::shown::Selection;
        use crate::app::Role;
        let font = FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT).unwrap();
        let selections = [
            Selection::Distance(Role::Wt),
            Selection::Distance(Role::Ko),
            Selection::Thickness(ThicknessMode::Wt),
            Selection::Thickness(ThicknessMode::Ko),
            Selection::Thickness(ThicknessMode::Difference),
        ];
        let mut text = fit_caption(FitKind::Scaled, 1.15, true)
            + &fit_caption(FitKind::AsExported, 1.0, false)
            + " · Nested — Overlay — {1} and {2}"
            + PANEL_LETTER_GAP
            + "A B C";
        use crate::app::palette::{DivergingScale, SequentialScale};
        for s in selections {
            text.push_str(s.caption());
            for d in DivergingScale::ALL {
                for q in SequentialScale::ALL {
                    text.push_str(&s.note(d, q));
                }
            }
        }
        let missing: Vec<char> = text.chars().filter(|c| font.glyph_id(*c).0 == 0).collect();
        assert!(missing.is_empty(), "no glyph for {missing:?}");
    }

    #[test]
    fn color_bar_uses_the_lut() {
        let bar = ColorBar {
            lut: lut_diverging(DivergingScale::RedBlue),
            min: -1.0,
            max: 1.0,
            units: "µm".into(),
            note: Some("Positive: sticks out".into()),
        };
        let mut img = black(400, 300);
        overlay(
            &mut img,
            &fit_caption(FitKind::Rigid, 1.0, false),
            Some(bar),
            PRESET_SCALE,
        );
        let PanelRect { x, y, w, h } = bar_rect(300, PRESET_SCALE);
        assert!(w > 0 && h > 0);
        let top = *img.get_pixel(x + w / 2, y + 4);
        let bottom = *img.get_pixel(x + w / 2, y + h - 5);
        assert!(top[0] > top[2] + 60, "top is reddish: {top:?}");
        assert!(bottom[2] > bottom[0] + 60, "bottom is bluish: {bottom:?}");
        assert!(changed(&img, x + w + 4..x + w + 120, y..y + h) > 50);
    }

    const fn rect(x: u32, y: u32, w: u32, h: u32) -> PanelRect {
        PanelRect { x, y, w, h }
    }

    #[test]
    fn layout_matches_figure_6() {
        let l = figure_layout([2400, 1800]);
        assert_eq!(l.scene, rect(24, 24 + 891 + 24, 2400, 1800), "the PNG size");
        assert_eq!(
            l.wt,
            rect(24, 24, 1188, 891),
            "half the width less a gutter"
        );
        assert_eq!(l.ko, rect(24 + 2400 - 1188, 24, 1188, 891));
        assert_eq!(l.canvas, [24 + 2400 + 24, 24 + 891 + 24 + 1800 + 24]);

        let odd = figure_layout([801, 3]);
        assert_eq!(odd.wt.size(), [388, 1]);
        assert_eq!(odd.ko.x + odd.ko.w, odd.scene.x + odd.scene.w);
        assert!(odd.wt.x + odd.wt.w + FIGURE_GUTTER <= odd.ko.x);
        assert!(odd.scene.x + odd.scene.w + FIGURE_GUTTER <= odd.canvas[0]);
    }

    #[test]
    fn the_figure_tiles_keep_the_3d_views_aspect() {
        for scene in [
            [2400, 1350],
            [1350, 2400],
            [256, 16_384],
            [16_384, 256],
            [2, 2],
        ] {
            let l = figure_layout(scene);
            assert_eq!(l.scene.size(), scene);
            assert_eq!(l.wt.size(), l.ko.size());
            let aspect = |r: PanelRect| r.w as f64 / r.h as f64;
            let off = (aspect(l.wt).ln() - aspect(l.scene).ln()).abs();
            assert!(
                off < 0.01 || l.wt.h == 1,
                "{scene:?}: WT {:?} vs 3D view {:?}",
                l.wt,
                l.scene
            );
            assert!(l.wt.x + l.wt.w <= l.ko.x, "{l:?}");
            assert!(l.ko.x + l.ko.w <= l.canvas[0] && l.scene.y + l.scene.h < l.canvas[1]);
        }
    }

    fn json(size: ExportSize) -> String {
        serde_json::to_string(&size).unwrap()
    }

    fn parse(text: &str) -> Option<ExportSize> {
        serde_json::from_str(text).ok()
    }

    #[test]
    fn png_sizes_read_back_and_refuse_what_cannot_be_rendered() {
        let wide = PngSize::new(2400, 1350).unwrap();
        let typed = PngSize::new(1000, 700).unwrap();
        assert_eq!(
            json(ExportSize::Custom(typed)),
            r#"{"pixels":{"width":1000,"height":700}}"#
        );
        assert_eq!(
            parse(&json(ExportSize::Custom(typed))),
            Some(ExportSize::Custom(typed))
        );
        let sixteen_nine = parse(r#"{"pixels":{"width":2400,"height":1350}}"#).unwrap();
        assert_eq!(
            sixteen_nine.label(),
            "16:9",
            "a preset's size reads back as the preset"
        );
        assert_eq!(json(sixteen_nine), json(ExportSize::Custom(wide)));
        assert_eq!(json(ExportSize::MatchView), r#""match_view""#);
        assert_eq!(parse(r#""match_view""#), Some(ExportSize::MatchView));
        for bad in [
            r#"{"pixels":{"width":0,"height":1350}}"#,
            r#"{"pixels":{"width":2400,"height":100000}}"#,
            r#"{"pixels":{"width":-1,"height":1350}}"#,
            r#"{"pixels":{"width":2400}}"#,
            r#""pixels""#,
            r#""large""#,
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(PngSize::new(255, 1000), None);
        assert_eq!(PngSize::new(1000, 16_385), None);
    }

    #[test]
    fn a_fixed_size_ignores_the_view_and_match_view_follows_it() {
        let size = ExportSize::Preset(PNG_PRESETS[0]);
        for view in [[300, 500], [1200, 700], [0, 0]] {
            assert_eq!(size.resolve(view, 8192), Some([2400, 1800]), "{view:?}");
        }
        let follow = ExportSize::MatchView;
        assert_eq!(follow.resolve([300, 500], 8192), Some([600, 1000]));
        assert_eq!(follow.resolve([1200, 700], 8192), Some([2400, 1400]));
        assert_eq!(follow.resolve([0, 700], 8192), None, "no view yet");
        assert_eq!(size.label(), "4:3");
        assert_eq!(ExportSize::Custom(PNG_PRESETS[0].size).label(), "Custom");
        assert_eq!(follow.label(), "Match view");
        assert_eq!(follow.pixels_per_point(2.0), 2.0, "as on screen");
        assert_eq!(size.pixels_per_point(2.0), 1.0, "the same on any screen");
    }

    #[test]
    fn oversized_exports_shrink_uniformly_to_the_limits() {
        let aspect = |[w, h]: [u32; 2]| w as f64 / h as f64;
        let wide = ExportSize::Custom(PngSize::new(16_000, 4_000).unwrap());
        let shrunk = wide.resolve([0, 0], 8192).unwrap();
        assert_eq!(shrunk, [8192, 2048], "to the texture limit");
        assert!((aspect(shrunk) - 4.0).abs() < 1e-3);

        let square = ExportSize::Custom(PngSize::new(8192, 8192).unwrap());
        let shrunk = square.resolve([0, 0], 8192).unwrap();
        let pixels = u64::from(shrunk[0]) * u64::from(shrunk[1]);
        assert!(pixels <= MAX_EXPORT_PIXELS && pixels > MAX_EXPORT_PIXELS * 99 / 100);
        assert_eq!(shrunk[0], shrunk[1]);

        let huge_view = ExportSize::MatchView
            .resolve([20_000, 15_000], 8192)
            .unwrap();
        assert!(
            huge_view[0] <= 8192 && huge_view[1] <= 8192,
            "{huge_view:?}"
        );
        assert!(
            (aspect(huge_view) - 4.0 / 3.0).abs() < 1e-3,
            "{huge_view:?}"
        );
        let thin = ExportSize::MatchView.resolve([3, 1_000_000], 8192).unwrap();
        assert!(thin[1] <= 8192 && thin[0] >= 1, "{thin:?}");
    }

    fn solid(w: u32, h: u32, c: [u8; 3]) -> image::RgbaImage {
        image::RgbaImage::from_pixel(w, h, image::Rgba([c[0], c[1], c[2], 255]))
    }

    fn differing(img: &image::RgbaImage, r: PanelRect, c: [u8; 3]) -> usize {
        (r.y..r.y + r.h)
            .flat_map(|y| (r.x..r.x + r.w).map(move |x| (x, y)))
            .filter(|&(x, y)| *img.get_pixel(x, y) != image::Rgba([c[0], c[1], c[2], 255]))
            .count()
    }

    #[test]
    fn a_figure_composes_labelled_panels_on_white() {
        let d = figure_layout([400, 300]);
        let (wt, ko, scene) = ([0, 0, 200], [200, 100, 0], [10, 10, 10]);
        let request = FigureRequest {
            layout: d,
            wt: solid(d.wt.w, d.wt.h, wt),
            ko: solid(d.ko.w, d.ko.h, ko),
            wt_label: "Control".to_string(),
            ko_label: ko_tile_label("Mutant", FitKind::Rigid, 1.0),
            tile_scale_bar: None,
            scene: solid(d.scene.w, d.scene.h, scene),
            gutter: [255, 255, 255],
            scene_annotations: Annotations {
                caption: fit_caption(FitKind::Rigid, 1.0, false),
                letter: None,
                bar: None,
                orientation: None,
                annotation_px_per_pt: PRESET_SCALE,
                key: None,
                ink: Ink::ON_DARK,
                markers: Vec::new(),
                scale_bar: None,
            },
        };
        let img = request.compose();
        assert_eq!(img.dimensions(), (d.canvas[0], d.canvas[1]));
        let inside = |x: u32, y: u32| {
            [d.wt, d.ko, d.scene]
                .iter()
                .any(|r| (r.x..r.x + r.w).contains(&x) && (r.y..r.y + r.h).contains(&y))
        };
        let not_white = img
            .enumerate_pixels()
            .filter(|&(x, y, p)| !inside(x, y) && p.0 != [255; 4])
            .count();
        assert_eq!(not_white, 0, "gutters and border are white");
        for (r, c) in [(d.wt, wt), (d.ko, ko), (d.scene, scene)] {
            assert_eq!(img.get_pixel(r.x + r.w - 2, r.y + 2).0[..3], c, "{r:?}");
        }
        let corner = |r: PanelRect| rect(r.x, r.y, r.w / 2, r.h / 2);
        assert!(
            differing(&img, corner(d.wt), wt) > 20,
            "the first surface's label"
        );
        assert!(
            differing(&img, corner(d.ko), ko) > 20,
            "the second surface's label"
        );
        let bottom = rect(
            d.scene.x,
            d.scene.y + d.scene.h / 2,
            d.scene.w,
            d.scene.h / 2,
        );
        assert!(differing(&img, bottom, scene) > 50, "the caption");
        let wt_label = image::imageops::crop_imm(&img, d.wt.x, d.wt.y, 80, 60).to_image();
        let ko_label = image::imageops::crop_imm(&img, d.ko.x, d.ko.y, 80, 60).to_image();
        let mask = |i: &image::RgbaImage, c: [u8; 3]| -> Vec<bool> {
            i.pixels().map(|p| p.0[..3] != c).collect()
        };
        assert_ne!(mask(&wt_label, wt), mask(&ko_label, ko));
    }

    #[test]
    fn each_tile_draws_the_tiles_own_scale_bar_in_its_top_right_corner() {
        let d = figure_layout([1200, 600]);
        let grey = [10, 10, 10];
        let compose_named = |bar: Option<ScaleBar>, name: &str| {
            FigureRequest {
                layout: d,
                wt: solid(d.wt.w, d.wt.h, grey),
                ko: solid(d.ko.w, d.ko.h, grey),
                wt_label: name.to_string(),
                ko_label: String::new(),
                tile_scale_bar: bar,
                scene: solid(d.scene.w, d.scene.h, grey),
                gutter: grey,
                scene_annotations: Annotations {
                    caption: String::new(),
                    letter: None,
                    bar: None,
                    orientation: None,
                    annotation_px_per_pt: 1.0,
                    key: None,
                    ink: Ink::ON_DARK,
                    markers: Vec::new(),
                    scale_bar: None,
                },
            }
            .compose()
        };
        let compose = |bar| compose_named(bar, "");
        let corner = |r: PanelRect| PanelRect {
            x: r.x + r.w / 2,
            y: r.y,
            w: r.w / 2,
            h: r.h / 4,
        };
        let plain = compose(None);
        let barred = compose(Some(ScaleBar {
            px: 100.0,
            label: "20 µm at centre".into(),
        }));
        for tile in [d.wt, d.ko] {
            assert_eq!(differing(&plain, corner(tile), grey), 0);
            assert!(differing(&barred, corner(tile), grey) > 100, "{tile:?}");
        }
        assert_eq!(
            differing(&barred, d.scene, grey),
            0,
            "the 3D view keeps its own"
        );

        let bar = ScaleBar {
            px: 100.0,
            label: "20 µm at centre".into(),
        };
        let long = "A  a surface named at such length that it needs two lines or more";
        let named = compose_named(Some(bar.clone()), long);
        let changed = |x: u32, y: u32| {
            named.get_pixel(d.wt.x + x, d.wt.y + y) != barred.get_pixel(d.wt.x + x, d.wt.y + y)
        };
        let reach = (0..d.wt.w)
            .filter(|&x| (0..d.wt.h / 4).any(|y| changed(x, y)))
            .max()
            .expect("the name is drawn");
        let bar_left = d.wt.w as f32 - MARGIN_PT - bar.px;
        assert!(
            (reach as f32) < bar_left,
            "the name stops at {reach}, short of the bar at {bar_left}"
        );
    }

    #[test]
    fn a_figure_request_saves_the_canvas() {
        let dir = tmp_dir("export-figure");
        let d = figure_layout([80, 60]);
        let request = FigureRequest {
            layout: d,
            wt: black(d.wt.w, d.wt.h),
            ko: black(d.ko.w, d.ko.h),
            wt_label: "Surface 1".into(),
            ko_label: "Surface 2".into(),
            tile_scale_bar: None,
            scene: black(d.scene.w, d.scene.h),
            gutter: [255, 255, 255],
            scene_annotations: Annotations {
                caption: "x".into(),
                letter: None,
                bar: None,
                orientation: None,
                annotation_px_per_pt: PRESET_SCALE,
                key: None,
                ink: Ink::ON_DARK,
                markers: Vec::new(),
                scale_bar: None,
            },
        };
        let path = dir.join("figure.png");
        let message = request.write(&path).unwrap();
        assert_eq!(message, "Saved figure.png");
        let back = image::open(&path).unwrap().to_rgba8();
        assert_eq!(back.dimensions(), (d.canvas[0], d.canvas[1]));
        std::fs::remove_dir_all(dir).ok();
    }

    use crate::app::camera::{Axis, OrbitCamera};
    use crate::app::orientation::{gizmo_centre, Mark, GIZMO_MARGIN_PT, GIZMO_SIZE_PT};
    use crate::scene::PleiadScene;
    use glam::Vec2;

    fn perens() -> PleiadScene {
        PleiadScene {
            atlas: "perens_lsfm_mouse_20um:1.2".into(),
            node_ids: vec![],
            sample_dirs: vec![],
        }
    }

    fn gizmo(scene: Option<&PleiadScene>) -> Orientation {
        Orientation::new(OrbitCamera::default().view(), scene)
    }

    fn corner_of(w: u32, h: u32) -> (std::ops::Range<u32>, std::ops::Range<u32>) {
        let side = (2.0 * (GIZMO_SIZE_PT + GIZMO_MARGIN_PT)) as u32;
        (w - side..w, h - side..h)
    }

    fn differences(a: &image::RgbaImage, b: &image::RgbaImage) -> Vec<(u32, u32)> {
        assert_eq!(a.dimensions(), b.dimensions());
        a.enumerate_pixels()
            .filter(|&(x, y, p)| p != b.get_pixel(x, y))
            .map(|(x, y, _)| (x, y))
            .collect()
    }

    fn in_corner(points: &[(u32, u32)], w: u32, h: u32) -> bool {
        let (xs, ys) = corner_of(w, h);
        points.iter().all(|(x, y)| xs.contains(x) && ys.contains(y))
    }

    #[test]
    fn the_orientation_draws_in_the_bottom_right_corner_only() {
        for scene in [None, Some(perens())] {
            let mut img = black(500, 400);
            draw_orientation(&mut img, &gizmo(scene.as_ref()), PRESET_SCALE);
            let changed = differences(&img, &black(500, 400));
            assert!(changed.len() > 300, "{} pixels", changed.len());
            assert!(in_corner(&changed, 500, 400), "nothing outside the corner");
            let c = gizmo_centre(Vec2::new(500.0, 400.0), 2.0);
            for &(x, y) in &changed {
                let off = (Vec2::new(x as f32 + 0.5, y as f32 + 0.5) - c).abs();
                assert!(off.max_element() <= GIZMO_SIZE_PT + 3.0, "({x}, {y})");
            }
        }
    }

    fn line(marks: &[Mark], nth: usize) -> (Vec2, Vec2) {
        marks
            .iter()
            .filter_map(|m| match m {
                Mark::Line { from, to, .. } => Some((*from, *to)),
                Mark::Label { .. } => None,
            })
            .nth(nth)
            .unwrap()
    }

    #[test]
    fn the_exported_gizmo_dims_the_ends_pointing_away() {
        let o = gizmo(None);
        let mut img = black(400, 300);
        draw_orientation(&mut img, &o, PRESET_SCALE);
        let marks = o.marks(gizmo_centre(Vec2::new(400.0, 300.0), 2.0), 2.0);
        let brightness = |(from, to): (Vec2, Vec2)| {
            let p = from + (to - from) * 0.66;
            let mut best = 0;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let px = img.get_pixel((p.x as i32 + dx) as u32, (p.y as i32 + dy) as u32);
                    best = best.max(px.0[0]);
                }
            }
            best
        };
        let back = brightness(line(&marks, 0));
        let front = brightness(line(&marks, 5));
        assert!(front > 180, "a front line is light gray: {front}");
        assert!(back < 110 && back > 30, "a back line is dimmer: {back}");
    }

    #[test]
    fn the_labels_read_on_white_and_on_black() {
        let white = solid(400, 300, [255, 255, 255]);
        let o = Orientation::new(
            {
                let mut cam = OrbitCamera::default();
                cam.preset(Axis::PosZ);
                cam.view()
            },
            None,
        );
        let mut on_white = white.clone();
        draw_orientation(&mut on_white, &o, PRESET_SCALE);
        let dark = on_white.pixels().filter(|p| p.0[0] < 60).count();
        assert!(dark > 40, "{dark} dark outline pixels");
        let mut on_black = black(400, 300);
        draw_orientation(&mut on_black, &o, PRESET_SCALE);
        let bright = on_black.pixels().filter(|p| p.0[0] > 240).count();
        assert!(bright > 40, "{bright} white fill pixels");
    }

    fn bar() -> ColorBar {
        ColorBar {
            lut: lut_diverging(DivergingScale::RedBlue),
            min: -1.0,
            max: 1.0,
            units: "µm".into(),
            note: Some("Positive: sticks out".into()),
        }
    }

    #[test]
    fn a_screenshot_has_the_gizmo_only_when_asked() {
        let dir = tmp_dir("export-orientation");
        let base = solid(420, 320, [40, 60, 80]);
        let caption = fit_caption(FitKind::Rigid, 1.0, false);
        let mut old = base.clone();
        overlay(&mut old, &caption, Some(bar()), PRESET_SCALE);
        let shot = |orientation: Option<Orientation>, name: &str| {
            let path = dir.join(name);
            ScreenshotRequest {
                image: base.clone(),
                annotations: Annotations {
                    caption: caption.clone(),
                    letter: None,
                    bar: Some(bar()),
                    orientation,
                    annotation_px_per_pt: PRESET_SCALE,
                    key: None,
                    ink: Ink::ON_DARK,
                    markers: Vec::new(),
                    scale_bar: None,
                },
            }
            .write(&path)
            .unwrap();
            image::open(&path).unwrap().to_rgba8()
        };
        assert!(shot(None, "plain.png") == old, "the old overlay");
        let with = shot(Some(gizmo(Some(&perens()))), "gizmo.png");
        let changed = differences(&with, &old);
        assert!(changed.len() > 300, "{}", changed.len());
        assert!(in_corner(&changed, 420, 320));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn only_the_figure_s_bottom_panel_gets_the_gizmo() {
        let d = figure_layout([600, 400]);
        let request = |orientation| FigureRequest {
            layout: d,
            wt: solid(d.wt.w, d.wt.h, [0, 0, 200]),
            ko: solid(d.ko.w, d.ko.h, [200, 100, 0]),
            wt_label: "Surface 1".into(),
            ko_label: "Surface 2".into(),
            tile_scale_bar: None,
            scene: solid(d.scene.w, d.scene.h, [10, 10, 10]),
            gutter: [255, 255, 255],
            scene_annotations: Annotations {
                caption: fit_caption(FitKind::Rigid, 1.0, false),
                letter: None,
                bar: Some(bar()),
                orientation,
                annotation_px_per_pt: PRESET_SCALE,
                key: None,
                ink: Ink::ON_DARK,
                markers: Vec::new(),
                scale_bar: None,
            },
        };
        let without = request(None).compose();
        let with = request(Some(gizmo(None))).compose();
        let changed = differences(&with, &without);
        assert!(changed.len() > 300, "{}", changed.len());
        let (xs, ys) = corner_of(d.scene.w, d.scene.h);
        for &(x, y) in &changed {
            assert!(
                x >= d.scene.x && y >= d.scene.y,
                "({x}, {y}) outside the bottom panel"
            );
            let (px, py) = (x - d.scene.x, y - d.scene.y);
            assert!(xs.contains(&px) && ys.contains(&py), "({px}, {py})");
        }
    }

    fn fullest_annotations(scale: f32) -> Annotations {
        use crate::app::names::{SurfaceNames, MAX_CHARS};
        let names = SurfaceNames::new(&"W".repeat(MAX_CHARS), &"Mut ".repeat(MAX_CHARS / 4));
        use crate::app::colormap::ThicknessMode;
        use crate::app::palette::SequentialScale;
        use crate::app::shown::Selection;
        use crate::app::Role;
        let selections = [
            Selection::Distance(Role::Wt),
            Selection::Distance(Role::Ko),
            Selection::Thickness(ThicknessMode::Wt),
            Selection::Thickness(ThicknessMode::Ko),
            Selection::Thickness(ThicknessMode::Difference),
        ];
        let longest = |texts: Vec<String>| texts.into_iter().max_by_key(|t| t.chars().count());
        let fit = fit_caption(FitKind::Scaled, 1.0415, true);
        let captions = selections.map(|s| format!("{} · {fit}", names.fill(s.caption())));
        let notes = selections.iter().flat_map(|s| {
            let names = &names;
            DivergingScale::ALL
                .into_iter()
                .flat_map(move |d| SequentialScale::ALL.map(|q| names.fill(&s.note(d, q))))
        });
        Annotations {
            caption: longest(captions.to_vec()).unwrap(),
            letter: None,
            bar: Some(ColorBar {
                min: -72.52,
                max: 72.52,
                note: longest(notes.collect()),
                ..bar()
            }),
            orientation: Some(gizmo(Some(&perens()))),
            annotation_px_per_pt: scale,
            key: Some(crate::app::shown::nested_key(
                &crate::app::palette::Palette::default(),
                crate::app::look::NestedMode::SeeThrough,
                true,
                &names,
            )),
            ink: Ink::ON_DARK,
            markers: Vec::new(),
            scale_bar: None,
        }
    }

    fn inked_box(img: &image::RgbaImage, background: [u8; 3]) -> [u32; 4] {
        let mut b = [u32::MAX, u32::MAX, 0, 0];
        for (x, y, p) in img.enumerate_pixels() {
            if p.0[..3] != background {
                b = [b[0].min(x), b[1].min(y), b[2].max(x + 1), b[3].max(y + 1)];
            }
        }
        b
    }

    fn caption_box(caption: &str, size: ExportSize, png: [u32; 2]) -> [u32; 4] {
        let mut img = black(png[0], png[1]);
        overlay(&mut img, caption, None, size.annotation_scale(png));
        inked_box(&img, [0, 0, 0])
    }

    #[test]
    fn on_white_the_annotations_turn_dark_and_the_key_shows_its_colours() {
        let white = [255, 255, 255];
        let mut img = solid(600, 400, white);
        let mut a = fullest_annotations(PRESET_SCALE);
        a.bar = None;
        a.ink = Ink::on(Background::White);
        let key = a.key.clone().unwrap();
        annotate(&mut img, a);
        let darkest = img
            .pixels()
            .map(|p| p.0[..3].iter().map(|&c| u32::from(c)).sum::<u32>());
        assert!(darkest.min().unwrap() < 3 * 80, "dark text on white");
        for entry in &key.entries {
            assert!(
                img.pixels().any(|p| p.0[..3] == entry.rgb),
                "the key shows {:?}",
                entry.label
            );
        }
    }

    #[test]
    fn a_panels_letter_has_the_top_left_corner_and_the_legend_starts_under_it() {
        let background = [90, 90, 90];
        let scale = 2.0;
        let drawn = |letter: Option<&str>, bar: Option<ColorBar>, key: Option<SwatchKey>| {
            let mut img = solid(1600, 1200, background);
            overlay_in(&mut img, "", letter, bar, key.as_ref(), scale, Ink::ON_DARK);
            inked_box(&img, background)
        };
        let [left, top, right, bottom] = drawn(Some(SCENE_PANEL_LETTER), None, None);
        let inset = [TEXT_INSET_X_PT, TEXT_INSET_Y_PT].map(|v| (v * scale) as u32);
        assert!(
            left >= inset[0] && top >= inset[1] && right < 80 && bottom < 80,
            "the letter is in the top left corner, as a tile's is: {:?}",
            [left, top, right, bottom]
        );
        let key = fullest_annotations(scale).key;
        for (name, plain, lettered) in [
            (
                "colour bar",
                drawn(None, Some(bar()), None),
                drawn(Some(SCENE_PANEL_LETTER), Some(bar()), None),
            ),
            (
                "key",
                drawn(None, None, key.clone()),
                drawn(Some(SCENE_PANEL_LETTER), None, key.clone()),
            ),
        ] {
            let down = lettered[3] - plain[3];
            assert!(
                down > 0 && plain[1] + down >= bottom,
                "the {name} starts under the letter: {plain:?} then {lettered:?}"
            );
            assert_eq!(
                (lettered[0].min(plain[0]), lettered[2]),
                (plain[0], plain[2]),
                "the {name} keeps its place across"
            );
        }
    }

    #[test]
    fn a_number_in_the_movie_moves_only_to_a_side_of_its_ring_it_then_keeps() {
        let home = [12.0, -12.0];
        let aside = [12.0, 25.0];
        let other = [-20.0, -12.0];
        let side = |f: usize| match f {
            39 | 0 | 10..=12 => aside,
            20..=31 => other,
            _ => home,
        };
        let marker = |at: [f32; 2], off: [f32; 2], number| PlacedMarker {
            at,
            label_bottom_left: [at[0] + off[0], at[1] + off[1]],
            number,
            marked: false,
            behind: false,
        };
        let mut frames: Vec<_> = (0..40)
            .map(|f| {
                vec![
                    marker([100.0 + f as f32, 80.0], side(f), 1),
                    marker([50.0, 50.0], home, 2),
                ]
            })
            .collect();
        let before = frames.clone();
        steady_labels(&mut frames, 6);
        for (f, markers) in frames.iter().enumerate() {
            let m = markers[0];
            let off = [
                m.label_bottom_left[0] - m.at[0],
                m.label_bottom_left[1] - m.at[1],
            ];
            let want = if (20..=31).contains(&f) { other } else { home };
            assert!(
                (off[0] - want[0]).abs() < 0.01 && (off[1] - want[1]).abs() < 0.01,
                "picture {f}: the number is {off:?} from its ring, not {want:?}"
            );
            assert_eq!(m.at, before[f][0].at, "the ring itself is not moved");
            assert_eq!(
                markers[1], before[f][1],
                "a number that never moves is left alone"
            );
        }
    }

    #[test]
    fn a_slower_turn_is_a_longer_movie_with_no_more_pictures_than_the_middle_one() {
        let turns = MovieTurn::ALL.map(|t| (t.seconds(), t.frames_per_second(), t.frames()));
        assert_eq!(turns, [(3, 24, 72), (6, 24, 144), (12, 12, 144)]);
        assert_eq!(MovieTurn::default(), MovieTurn::Steady);
        assert_eq!(MovieTurn::ALL.map(MovieTurn::label), ["3 s", "6 s", "12 s"]);
    }

    #[test]
    fn a_small_png_keeps_its_annotations_inside_it_apart_and_as_large_as_on_screen() {
        let background = [90, 90, 90];
        let short = fit_caption(FitKind::Rigid, 1.0, false);
        let letters = |size: ExportSize, png: [u32; 2]| {
            let [_, top, _, bottom] = caption_box(&short, size, png);
            bottom - top
        };
        let on_preset = letters(ExportSize::default(), [2400, 1800]);
        let crowded = [
            ("caption", "colour bar"),
            ("colour bar", "orientation"),
            ("caption", "key"),
        ];
        let mut scale_bars = 0;
        for (png, may_touch) in [
            ([512, 384], &[][..]),
            ([960, 540], &[]),
            ([1024, 256], &[]),
            ([256, 1024], &[]),
            ([256, 256], &crowded),
        ] {
            let size = ExportSize::Custom(PngSize::new(png[0], png[1]).unwrap());
            let scale = size.annotation_scale(png);
            let drawn = |draw: &dyn Fn(&mut image::RgbaImage, Annotations)| {
                let mut img = solid(png[0], png[1], background);
                draw(&mut img, fullest_annotations(scale));
                inked_box(&img, background)
            };
            let compact = legend_is_compact(png[0] as f32 / scale);
            let mut parts = vec![
                (
                    "caption",
                    drawn(&|img, a| {
                        let font =
                            FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT).unwrap();
                        let note = a.bar.and_then(|b| b.note).filter(|_| compact);
                        draw_foot(img, &font, &a.caption, note.as_deref(), scale, Ink::ON_DARK);
                    }),
                ),
                (
                    "colour bar",
                    drawn(&|img, a| {
                        let bar = a.bar.map(|b| ColorBar {
                            note: b.note.filter(|_| !compact),
                            ..b
                        });
                        overlay(img, "", bar, scale)
                    }),
                ),
                (
                    "orientation",
                    drawn(&|img, a| draw_orientation(img, &a.orientation.unwrap(), scale)),
                ),
                (
                    "key",
                    drawn(&|img, a| {
                        overlay_in(img, "", None, None, a.key.as_ref(), scale, Ink::ON_DARK)
                    }),
                ),
            ];
            let width_pt = png[0] as f32 / scale;
            let px_per_unit = SCALE_BAR_MAX_SHARE * width_pt * scale / 5.001;
            if let Some(bar) = scale_bar(px_per_unit, width_pt, scale, "µm") {
                scale_bars += 1;
                parts.push((
                    "scale bar",
                    drawn(&|img, _| draw_scale_bar(img, &bar, scale, Ink::ON_DARK)),
                ));
            }
            let edge = 4;
            for &(name, [left, top, right, bottom]) in &parts {
                assert!(
                    left >= edge
                        && top >= edge
                        && right + edge <= png[0]
                        && bottom + edge <= png[1],
                    "{png:?}: the {name} spans {:?}",
                    [left, top, right, bottom]
                );
            }
            let apart = |a: [u32; 4], b: [u32; 4]| {
                a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1]
            };
            let overlapping: Vec<_> = parts
                .iter()
                .enumerate()
                .flat_map(|(k, (a, ra))| {
                    parts[k + 1..]
                        .iter()
                        .filter(move |(_, rb)| !apart(*ra, *rb))
                        .map(move |(b, rb)| (*a, *ra, *b, *rb))
                })
                .collect();
            let one_or_other = ("colour bar", "key");
            assert!(
                overlapping
                    .iter()
                    .all(|(a, _, b, _)| (*a, *b) == one_or_other || may_touch.contains(&(*a, *b))),
                "{png:?}: overlapping {overlapping:?}"
            );
            assert!(
                2 * letters(size, png) + 2 >= on_preset,
                "{png:?}: the caption is as large as on screen, half its size on a preset"
            );
        }
        assert!(scale_bars > 0, "a wide enough PNG has a scale bar");
    }

    #[test]
    fn a_scale_bar_is_a_round_length_of_at_most_a_fifth_of_the_width() {
        let bar = scale_bar(3.0, 1000.0, 1.0, "µm").unwrap();
        assert_eq!(bar.label, "50 µm at centre");
        assert!((bar.px - 150.0).abs() < 1e-3);
        let bar = scale_bar(6000.0, 1000.0, 1.0, "mm").unwrap();
        assert_eq!(bar.label, "0.02 mm at centre");
        assert_eq!(
            scale_bar(3.0, 1000.0, 1.0, "").unwrap().label,
            "50 at centre"
        );
        assert_eq!(
            scale_bar(3.0, SCALE_BAR_MIN_WIDTH_PT - 1.0, 1.0, "µm"),
            None
        );
        assert_eq!(scale_bar(f32::INFINITY, 1000.0, 1.0, "µm"), None);
    }

    #[test]
    fn a_long_tile_name_breaks_to_stay_inside_a_small_tile() {
        let background = [90, 90, 90];
        let long = ko_tile_label("Heterozygous littermate", FitKind::Scaled, 1.0415);
        let unbroken = ko_tile_label(
            &"W".repeat(crate::app::names::MAX_CHARS),
            FitKind::Scaled,
            1.0415,
        );
        let inked = |text: &str, scene: [u32; 2], size: ExportSize| {
            let tile = figure_layout(scene).ko;
            let mut img = solid(tile.w, tile.h, background);
            label(&mut img, text, size.annotation_scale(scene));
            (tile, inked_box(&img, background))
        };
        for scene in [[256, 256], [256, 1024], [512, 384]] {
            let size = ExportSize::Custom(PngSize::new(scene[0], scene[1]).unwrap());
            for name in [&long, &unbroken] {
                let (tile, [left, top, right, bottom]) = inked(name, scene, size);
                let edge = 4;
                assert!(
                    left >= edge
                        && top >= edge
                        && right + edge <= tile.w
                        && bottom + edge <= tile.h,
                    "{scene:?} {name}: the name spans {:?} of a {} × {} tile",
                    [left, top, right, bottom],
                    tile.w,
                    tile.h
                );
            }
        }
        let preset = PNG_PRESETS[0];
        let height = |text: &str| {
            let (_, [_, top, _, bottom]) =
                inked(text, preset.size.get(), ExportSize::Preset(preset));
            bottom - top
        };
        assert!(height(&long) < 2 * height("KO"), "one line on a preset");
    }

    #[test]
    fn annotations_keep_their_share_of_a_fixed_png_and_their_size_on_presets() {
        let caption = fit_caption(FitKind::Scaled, 1.0415, true);
        let width = |size: ExportSize, png: [u32; 2]| {
            let [left, _, right, _] = caption_box(&caption, size, png);
            right - left
        };
        let four_three = width(ExportSize::Preset(PNG_PRESETS[0]), [2400, 1800]);
        for preset in PNG_PRESETS {
            let preset_width = width(ExportSize::Preset(preset), preset.size.get());
            assert_eq!(preset_width, four_three, "{}", preset.name);
        }
        for view_png in [[600, 400], [4000, 3000]] {
            let follows = width(ExportSize::MatchView, view_png);
            assert_eq!(
                follows, four_three,
                "Match view at {view_png:?} draws it as on screen"
            );
        }
        let large = PngSize::new(4800, 3600).unwrap();
        let twice = width(ExportSize::Custom(large), large.get());
        assert!(
            twice.abs_diff(2 * four_three) <= 2,
            "twice the 4:3 preset's size, twice its caption: {twice} vs {four_three}"
        );
    }

    #[test]
    fn a_movie_is_h264_in_an_mp4_that_decodes_to_the_pictures_it_was_made_from() {
        const FLAT: [u8; 3] = [30, 30, 30];
        let (w, h, count, fps) = (160u32, 96u32, 30u32, 24u32);
        let frame = |i: u32| {
            image::RgbaImage::from_fn(w, h, |x, y| {
                if x < 16 {
                    image::Rgba([
                        (y * 2 + 20) as u8,
                        255 - (y * 2) as u8,
                        (y * 3 % 256) as u8,
                        255,
                    ])
                } else if x >= 100 {
                    image::Rgba([FLAT[0], FLAT[1], FLAT[2], 255])
                } else {
                    let v = (x * 7 + y * 5 + i * 37) % 256;
                    image::Rgba([v as u8, (v * 3 % 256) as u8, (255 - v) as u8, 255])
                }
            })
        };
        let pictures = (0..count)
            .map(|i| {
                let image = frame(i);
                YUVBuffer::from_rgb_source(RgbaSliceU8::new(
                    image.as_raw(),
                    (w as usize, h as usize),
                ))
            })
            .collect();
        let dir = crate::test_support::TempDir::new("movie-mp4");
        let path = dir.join("m.mp4");
        write_mp4(
            MovieFrames {
                size: [w, h],
                frames_per_second: fps,
                pictures,
            },
            &path,
        )
        .unwrap();

        let movie = read_mp4(&std::fs::read(&path).unwrap());
        assert_eq!(movie.size, [w, h]);
        assert!((movie.seconds - f64::from(count) / f64::from(fps)).abs() < 1e-3);
        let expected_keys: Vec<bool> = (0..count).map(|i| i % fps == 0).collect();
        assert_eq!(
            movie.keys, expected_keys,
            "a key frame each second, and the first"
        );
        let pixel = |picture: &[u8], x: u32, y: u32| {
            let o = ((y * w + x) * 3) as usize;
            [picture[o], picture[o + 1], picture[o + 2]]
        };
        let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 8);
        for (i, picture) in movie.pictures.iter().enumerate() {
            assert!(
                near(pixel(picture, 130, 50), FLAT),
                "frame {i}'s background"
            );
            let want = [120, 155, 150];
            assert!(
                near(pixel(picture, 8, 50), want),
                "frame {i}'s bar: {:?}",
                pixel(picture, 8, 50)
            );
        }
        assert!(
            movie.pictures[0] != movie.pictures[1],
            "the rest does change"
        );
    }

    #[test]
    fn a_movie_has_even_sides_for_a_png_with_odd_ones() {
        for png in [
            [257, 301],
            [301, 257],
            [1279, 1279],
            [1281, 1279],
            [3001, 1687],
            [257, 16_383],
            [16_383, 16_383],
        ] {
            let (size, _) = movie_size(png);
            assert!(
                size.iter().all(|v| v % 2 == 0 && *v > 0),
                "{png:?} makes a movie of {size:?}"
            );
        }
    }

    #[test]
    fn a_stale_state_refuses_as_stale_before_any_other_reason() {
        use crate::align::{AlignResult, StartCandidate};
        use crate::app::chain::{CompareKey, Pair};
        use crate::compare::prepare_mesh;
        use crate::test_support::uv_sphere;

        let surface = |name: &str| {
            let sphere = uv_sphere(Vec3::ZERO, 10.0, 12, 24);
            Arc::new(prepare_mesh(PathBuf::from(name), sphere).unwrap())
        };
        let (wt, ko) = (surface("wt.stl"), surface("ko.stl"));
        let comparisons = Arc::new(Comparisons {
            key: CompareKey {
                pair: Pair::of(&wt, &ko),
                fits: PerFit::from_fn(|kind| AlignResult {
                    kind,
                    pose: Similarity::IDENTITY,
                    icp_rms: None,
                    candidate: StartCandidate::AsImaged,
                    refine_iterations: 0,
                }),
                poses: PerFit::from_fn(|_| Similarity::IDENTITY),
                nudged: PerFit::from_fn(|_| false),
                voxel: 1.0,
            },
            fits: PerFit::from_fn(|_| Err("too far apart".to_string())),
            rows: Vec::new(),
        });
        let state = |stale| ExportState {
            now: SystemTime::UNIX_EPOCH,
            stale,
            gpu: false,
            max_side: 8192,
            view_px: [0, 0],
            size: ExportSize::default(),
            movie_turn: MovieTurn::default(),
            run: Some(Run {
                wt: Arc::clone(&wt),
                ko: Arc::clone(&ko),
                names: SurfaceNames::default(),
                comparisons: Arc::clone(&comparisons),
                units: String::new(),
                active: FitKind::Rigid,
                pose: Similarity::IDENTITY,
                nested: None,
                view: ViewDraw {
                    camera: OrbitCamera::default(),
                    pixels_per_point: 1.0,
                    layers: Vec::new(),
                    strands: StrandDraw {
                        width_px: 1.0,
                        on_top: false,
                        show_strands: false,
                        show_crosses: false,
                    },
                    background: Background::Plain,
                    caption: String::new(),
                    bar: None,
                    key: None,
                    orientation: None,
                    markers: Vec::new(),
                    scale_bar: false,
                },
            }),
        };
        assert!(
            matches!(
                state(false).can_draw(ExportKind::Png),
                Err(Refusal::FitUnavailable { .. })
            ),
            "up to date, the same state has other reasons to refuse"
        );
        for kind in ExportKind::ALL {
            assert_eq!(state(true).can_draw(kind), Err(Refusal::Stale), "{kind:?}");
        }
    }
}
