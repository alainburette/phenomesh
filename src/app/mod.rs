pub mod camera;
pub mod chain;
#[cfg(test)]
mod chain_tests;
pub mod colormap;
pub mod debounce;
mod demo;
mod dialogs;
mod drop;
mod example;
pub mod export;
mod folder;
pub mod look;
mod manual;
mod matrix;
pub mod names;
pub mod notation;
pub mod orientation;
pub mod palette;
pub mod persistence;
pub mod recent;
pub mod render;
pub mod setup_library;
pub mod setups;
mod shown;
mod spots;
pub mod summary;
pub mod theme;

use crate::align::{total_pose, AlignResult, FitKind, Nudge, PerFit, StartCandidate};
use crate::compare::{
    prepare_mesh, prepare_region, read_mesh_file, CompareError, LoadedFile, Prepared,
};
use crate::grid::GridError;
use crate::mesh::Mesh;
use crate::metrics::{MetricRow, Unit};
use crate::obj::{display_name, ObjRegion};
use crate::smooth::SmoothedMesh;
use camera::{Axis, OrbitCamera};
use chain::runner::JobKind;
use chain::{Chain, Comparisons, JobOutput, RegionChoice, Stale};
use colormap::ThicknessMode;
use debounce::Debounce;
use dialogs::FileDialogs;
use export::preview::FigurePreview;
#[cfg(test)]
use export::preview::STALE_PREVIEW_TINT;
#[cfg(test)]
use export::{CsvRequest, Picture, StlRequest};
use export::{
    ExportBackground, ExportKind, ExportSize, ExportState, Exports, Framing, Outcome, PngSize,
    Refusal, Run, ViewDraw,
};
use glam::{Mat4, Vec3};
use look::{Bases, DistanceLook, Look, NestedMode, Size, SizeOption};
use names::SurfaceNames;
use notation::Measure;
use orientation::Orientation;
use palette::{
    load_settings, matching_preset, too_similar, AutoOr, DivergingScale, LineMode, PaletteChoice,
    Preset, Rgb, SequentialScale, Settings, StripeAxis, SurfacePattern, UnitInterval,
};
use persistence::SettingsWriter;
use recent::{Opened, RecentPair};
#[cfg(test)]
use render::{Background, StrandDraw};
use render::{Geometry, LayerKey, Swatch};
use setup_library::SetupLibrary;
use setups::setups_path_beside;
use shown::{Shown, ShownScene};
use spots::SpotList;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant, SystemTime};

const ERROR_COLOR: egui::Color32 = theme::ERROR;
const WARN_COLOR: egui::Color32 = theme::WARN;
const CAPTION_INSET: egui::Vec2 = egui::vec2(12.0, -10.0);
const VIEW_TEXT: egui::Color32 = egui::Color32::from_gray(225);
const VIEW_BUTTONS_INSET: f32 = 8.0;

const UNITS: [&str; 4] = ["nm", "µm", "mm", "voxels"];

#[derive(Clone, Debug, PartialEq)]
enum Status {
    Progress(String),
    Warning(String),
    Error(String),
}

impl Status {
    fn text(&self) -> String {
        match self {
            Status::Progress(text) => text.clone(),
            Status::Warning(text) => format!("Warning: {text}"),
            Status::Error(text) => format!("Error: {text}"),
        }
    }

    fn color(&self) -> egui::Color32 {
        match self {
            Status::Progress(_) => theme::TEXT,
            Status::Warning(_) => WARN_COLOR,
            Status::Error(_) => ERROR_COLOR,
        }
    }

    fn view_color(&self) -> egui::Color32 {
        match self {
            Status::Progress(_) => VIEW_TEXT,
            Status::Warning(_) => theme::VIEW_WARN,
            Status::Error(_) => theme::VIEW_ERROR,
        }
    }

    fn paint(
        &self,
        painter: &egui::Painter,
        anchor: egui::Pos2,
        align: egui::Align2,
        size: f32,
        wrap_width: f32,
    ) {
        let font = egui::FontId::proportional(size);
        let galley = painter.layout(self.text(), font, self.view_color(), wrap_width);
        let at = align.anchor_size(anchor, galley.size()).min;
        painter.galley(at, galley, self.view_color());
    }
}

fn warning_label(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    let status = Status::Warning(text.into());
    ui.colored_label(status.color(), status.text())
}

fn error_label(ui: &mut egui::Ui, text: impl Into<String>) {
    let status = Status::Error(text.into());
    ui.colored_label(status.color(), status.text());
}

struct PanelWidth {
    default: f32,
    min: f32,
    max: f32,
}

const PANEL_GRAB_RADIUS: f32 = 6.0;

const MAX_PANELS_SHARE: f32 = 0.4;

impl PanelWidth {
    fn range(&self, window_width: f32, beside: f32) -> egui::Rangef {
        let share = (MAX_PANELS_SHARE * window_width - beside).floor();
        egui::Rangef::new(self.min, self.max.min(share).max(self.min))
    }
}

const CONTROLS_WIDTH: PanelWidth = PanelWidth {
    default: 320.0,
    min: 308.0,
    max: 480.0,
};
const NUMBERS_WIDTH: PanelWidth = PanelWidth {
    default: 270.0,
    min: 220.0,
    max: 640.0,
};
const MIN_WINDOW_SIZE: [f32; 2] = [1024.0, 640.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Wt,
    Ko,
}

impl Role {
    fn index(self) -> usize {
        self as usize
    }

    fn load_kind(self) -> JobKind {
        match self {
            Role::Wt => JobKind::LoadWt,
            Role::Ko => JobKind::LoadKo,
        }
    }

    fn other(self) -> Role {
        match self {
            Role::Wt => Role::Ko,
            Role::Ko => Role::Wt,
        }
    }

    fn layer(self) -> LayerKey {
        match self {
            Role::Wt => LayerKey::Wt,
            Role::Ko => LayerKey::Ko,
        }
    }

    fn swatch(self) -> Swatch {
        match self {
            Role::Wt => Swatch::Wt,
            Role::Ko => Swatch::Ko,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PerRole<T>([T; 2]);

impl<T> PerRole<T> {
    pub fn map<U>(self, f: impl FnMut(T) -> U) -> PerRole<U> {
        PerRole(self.0.map(f))
    }

    pub fn iter(&self) -> std::slice::Iter<'_, T> {
        self.0.iter()
    }

    pub fn swap(&mut self) {
        self.0.swap(0, 1);
    }
}

impl<T> std::ops::Index<Role> for PerRole<T> {
    type Output = T;

    fn index(&self, role: Role) -> &T {
        &self.0[role.index()]
    }
}

impl<T> std::ops::IndexMut<Role> for PerRole<T> {
    fn index_mut(&mut self, role: Role) -> &mut T {
        &mut self.0[role.index()]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    #[default]
    Overlay,
    Distance,
    Nested,
    Thickness,
}

impl ViewMode {
    const ALL: [ViewMode; 4] = [
        ViewMode::Overlay,
        ViewMode::Distance,
        ViewMode::Nested,
        ViewMode::Thickness,
    ];

    fn label(self) -> &'static str {
        match self {
            ViewMode::Overlay => "Overlay",
            ViewMode::Distance => "Distance",
            ViewMode::Nested => "Nested",
            ViewMode::Thickness => "Thickness",
        }
    }

    fn available(self, has_comparisons: bool) -> bool {
        match self {
            ViewMode::Overlay => true,
            ViewMode::Distance | ViewMode::Nested | ViewMode::Thickness => has_comparisons,
        }
    }

    fn unavailable_reason(self) -> &'static str {
        match self {
            ViewMode::Overlay => "",
            ViewMode::Distance | ViewMode::Nested | ViewMode::Thickness => {
                "Open both surfaces first"
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Open(Role),
    Swap,
    Show(ViewMode),
    Fit(FitKind),
    ResetView,
    ToggleNumbers,
    ToggleControls,
    ToggleFrame,
    ToggleManual,
    SaveView,
    SaveFigure,
    SaveMovie,
    SaveCsv,
    SaveStl,
}

impl Command {
    fn describe(self, names: &SurfaceNames) -> String {
        match self {
            Command::Open(role) => format!("Open {}", names.of(role)),
            Command::Swap => names.fill("Swap {1} and {2}"),
            Command::Show(mode) => format!("{} view", mode.label()),
            Command::Fit(kind) => format!("{} fit", kind.label()),
            Command::ResetView => "Reset the camera".to_string(),
            Command::ToggleNumbers => "Show or hide Numbers".to_string(),
            Command::ToggleControls => "Show or hide the controls".to_string(),
            Command::ToggleFrame => "Show or hide the PNG frame".to_string(),
            Command::ToggleManual => "Show or hide the user manual".to_string(),
            Command::SaveView => "Save the 3D view (PNG)".to_string(),
            Command::SaveFigure => "Save the figure panel (PNG)".to_string(),
            Command::SaveMovie => "Save a turntable movie (MP4)".to_string(),
            Command::SaveCsv => "Save the numbers (CSV)".to_string(),
            Command::SaveStl => "Save the meshes (STL)".to_string(),
        }
    }
}

const fn plain(key: egui::Key) -> egui::KeyboardShortcut {
    egui::KeyboardShortcut::new(egui::Modifiers::NONE, key)
}

const fn ctrl(key: egui::Key) -> egui::KeyboardShortcut {
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, key)
}

const fn ctrl_shift(key: egui::Key) -> egui::KeyboardShortcut {
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT), key)
}

const fn alt(key: egui::Key) -> egui::KeyboardShortcut {
    egui::KeyboardShortcut::new(egui::Modifiers::ALT, key)
}

const fn shift(key: egui::Key) -> egui::KeyboardShortcut {
    egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, key)
}

/// Matching ignores an extra Shift or Alt, so each such variant comes before the plain one it
/// extends.
const SHORTCUTS: [(egui::KeyboardShortcut, Command); 20] = [
    (ctrl_shift(egui::Key::C), Command::SaveCsv),
    (ctrl_shift(egui::Key::M), Command::SaveStl),
    (ctrl_shift(egui::Key::O), Command::Open(Role::Ko)),
    (ctrl(egui::Key::O), Command::Open(Role::Wt)),
    (ctrl_shift(egui::Key::E), Command::SaveFigure),
    (ctrl_shift(egui::Key::G), Command::SaveMovie),
    (ctrl(egui::Key::E), Command::SaveView),
    (alt(egui::Key::Num1), Command::Fit(FitKind::ALL[0])),
    (alt(egui::Key::Num2), Command::Fit(FitKind::ALL[1])),
    (alt(egui::Key::Num3), Command::Fit(FitKind::ALL[2])),
    (plain(egui::Key::Num1), Command::Show(ViewMode::Overlay)),
    (plain(egui::Key::Num2), Command::Show(ViewMode::Distance)),
    (plain(egui::Key::Num3), Command::Show(ViewMode::Nested)),
    (plain(egui::Key::Num4), Command::Show(ViewMode::Thickness)),
    (plain(egui::Key::R), Command::ResetView),
    (plain(egui::Key::N), Command::ToggleNumbers),
    (plain(egui::Key::C), Command::ToggleControls),
    (plain(egui::Key::F), Command::ToggleFrame),
    (plain(egui::Key::F1), Command::ToggleManual),
    (shift(egui::Key::S), Command::Swap),
];

const KEY_LIST_ORDER: [Command; 20] = [
    Command::Open(Role::Wt),
    Command::Open(Role::Ko),
    Command::Swap,
    Command::Show(ViewMode::Overlay),
    Command::Show(ViewMode::Distance),
    Command::Show(ViewMode::Nested),
    Command::Show(ViewMode::Thickness),
    Command::Fit(FitKind::ALL[0]),
    Command::Fit(FitKind::ALL[1]),
    Command::Fit(FitKind::ALL[2]),
    Command::ResetView,
    Command::ToggleFrame,
    Command::ToggleControls,
    Command::ToggleNumbers,
    Command::SaveView,
    Command::SaveFigure,
    Command::SaveMovie,
    Command::SaveCsv,
    Command::SaveStl,
    Command::ToggleManual,
];

const HELP_MENU_MARGIN: f32 = 56.0;
const HELP_MENU_MIN_LIST: f32 = 120.0;

const MOUSE: [(&str, &str); 3] = [
    ("Drag", "Turn the view"),
    ("Right- or middle-drag", "Move it"),
    ("Scroll", "Zoom toward the pointer"),
];

const KEY_TURN_DEGREES: [f32; 2] = [15.0, 5.0];
const KEY_PAN_SHARE: f32 = 0.1;
const KEY_ZOOM_SCROLL: f32 = 100.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MovieNotice {
    Announced,
    Shown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ExportFocus {
    png: bool,
    movie: bool,
}

impl ExportFocus {
    fn or(self, other: ExportFocus) -> ExportFocus {
        ExportFocus {
            png: self.png || other.png,
            movie: self.movie || other.movie,
        }
    }
}

fn camera_key_rows(ctx: &egui::Context) -> [(String, String); 4] {
    let mac = matches!(ctx.os(), egui::os::OperatingSystem::Mac);
    let with = |modifiers| egui::ModifierNames::NAMES.format(&modifiers, mac);
    [
        ("Arrows".to_string(), "Turn the 3D view".to_string()),
        (
            format!("{}+Arrows", with(egui::Modifiers::SHIFT)),
            "Turn it by less".to_string(),
        ),
        (
            format!("{}+Arrows", with(egui::Modifiers::ALT)),
            "Move it".to_string(),
        ),
        ("+ and -".to_string(), "Zoom in and out".to_string()),
    ]
}

fn key_grid(ui: &mut egui::Ui, id: &str, rows: impl Iterator<Item = (String, String)>) {
    egui::Grid::new(id)
        .num_columns(2)
        .spacing(egui::vec2(16.0, 4.0))
        .show(ui, |ui| {
            for (keys, what) in rows {
                ui.label(egui::RichText::new(keys).strong());
                ui.label(what);
                ui.end_row();
            }
        });
}

fn buttons_width(ui: &egui::Ui, labels: &[&str], gap: f32) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let padding = 2.0 * ui.spacing().button_padding.x;
    let widths: f32 = labels
        .iter()
        .map(|label| {
            let galley = ui.painter().layout_no_wrap(
                label.to_string(),
                font.clone(),
                egui::Color32::PLACEHOLDER,
            );
            galley.size().x + padding
        })
        .sum();
    widths + gap * labels.len().saturating_sub(1) as f32
}

const BAR_GROUP_GAP: f32 = 12.0;

fn shortcut_keys(ctx: &egui::Context, command: Command) -> String {
    let (shortcut, _) = SHORTCUTS
        .iter()
        .find(|(_, c)| *c == command)
        .expect("every command has a shortcut");
    ctx.format_shortcut(shortcut)
}

fn shortcut_text(ctx: &egui::Context, command: Command) -> String {
    format!("Shortcut: {}", shortcut_keys(ctx, command))
}

fn command_hover(
    response: egui::Response,
    command: Command,
    about: &str,
    blocked: &str,
) -> egui::Response {
    demo::mark(&response, command);
    let shortcut = shortcut_text(&response.ctx, command);
    let text = |lead: &str| match lead {
        "" => shortcut.clone(),
        lead => format!("{lead}\n{shortcut}"),
    };
    response
        .on_hover_text(text(about))
        .on_disabled_hover_text(text(blocked))
}

const PICKER_STAGGER: f32 = 40.0;

const VIEW_FIT_MARGIN: f32 = 1.15;

const DEFAULT_FIXED_LINE: Rgb = Rgb([0xC8, 0xD8, 0x50]);

const SETTINGS_SAVE_DELAY: Duration = Duration::from_secs(1);

const SAME_NAMES_WARNING: &str = "Both surfaces have the same name, so labels cannot tell them \
     apart.";

const SIMILAR_COLOURS_WARNING: &str = "The two surface colours are hard to tell apart.";

const ICP_RMS_LABEL: &str = "Fit residual (ICP RMS)";
const ICP_RMS_NOTE: &str = "How far apart the surfaces stay after the automatic fit: the root \
     mean square distance between matched points when ICP (iterative closest point) stops. Rigid \
     uses all pairs, Scaled the best 90 %; As exported runs no ICP.";

const START_NOTE: &str = "The pose ICP started from. Each start is tried briefly and the closest \
     is refined: 'as imaged' keeps {2}'s orientation from its file, 'principal axes #1' to '#4' \
     turn {2} so its long, middle and short axes line up with {1}'s, four ways round. 'refined' \
     means Refine from here; As exported runs no ICP.";

const CLOSED_NOTE: &str = "Closed means watertight: no holes, so the surface has an inside. Holes \
     are filled when the file loads; where one cannot be, volume, Dice, Jaccard and the inside or \
     outside sign of distances are unreliable.";

const NO_REFINE_AS_EXPORTED: &str = "Refining would turn this into a Rigid fit";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapRefused {
    NothingOpen,
    StillLoading,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupRefused {
    NotCompared,
    NoSuchSetup,
    NothingToUndo,
    PairChanged,
}

struct Swapped {
    files: [PathBuf; 2],
    names: SurfaceNames,
}

pub struct CompareApp {
    pub chain: Chain,
    pub look: Look,
    pub show_numbers: bool,
    pub movie_turn: export::MovieTurn,
    movie_due: Option<MovieNotice>,
    pub show_controls: bool,
    pub names: SurfaceNames,
    name_drafts: PerRole<String>,
    pub recent: Vec<RecentPair>,
    settings_path: Option<PathBuf>,
    settings_seen: Settings,
    pub settings_debounce: Debounce,
    settings_writer: Option<SettingsWriter>,
    pub setups: SetupLibrary,
    pub units: String,
    drop_note: Option<String>,
    /// Whether the window receives dropped files. winit 0.30 delivers them on X11, macOS and
    /// Windows but not on Wayland, so there the app does not offer drag and drop.
    drop_supported: bool,
    pub camera: OrbitCamera,
    scene: ShownScene,
    framed: PerRole<Option<Weak<Prepared>>>,
    dialogs: FileDialogs,
    dialog_open: PerRole<bool>,
    dialog_tx: Sender<(Role, Option<PathBuf>)>,
    dialog_rx: Receiver<(Role, Option<PathBuf>)>,
    view_px: [u32; 2],
    view_ppp: f32,
    view_size: [f32; 2],
    framed_for: Option<(OrbitCamera, [f32; 2])>,
    pub exports: Exports,
    figure_preview: FigurePreview,
    spots: Option<SpotList>,
    marked_spot: Option<usize>,
    share_beyond: AutoOr<f32>,
    folder_run: Option<folder::FolderRun>,
    folder_dialog_open: bool,
    folder_tx: Sender<Option<PathBuf>>,
    folder_rx: Receiver<Option<PathBuf>>,
    folder_note: Option<String>,
    folder_voxel: Option<([PathBuf; 2], f32)>,
    example_dir: Option<PathBuf>,
    look_in_sight: ViewMode,
    pub show_frame: bool,
    swapped: Option<Swapped>,
    dropped_pair: Option<[PathBuf; 2]>,
    units_custom: bool,
    setup_undo: Option<setups::SetupUndo>,
    scroll_to_export: bool,
    show_method: bool,
    show_manual: bool,
    demo: demo::Demo,
    example_question: bool,
}

impl Default for CompareApp {
    fn default() -> Self {
        let (dialog_tx, dialog_rx) = channel();
        let (folder_tx, folder_rx) = channel();
        CompareApp {
            chain: Chain::default(),
            look: Look::default(),
            show_numbers: true,
            movie_turn: export::MovieTurn::default(),
            movie_due: None,
            show_controls: true,
            names: SurfaceNames::default(),
            name_drafts: PerRole::default(),
            recent: Vec::new(),
            settings_path: None,
            settings_seen: Settings::default(),
            settings_debounce: Debounce::new(SETTINGS_SAVE_DELAY),
            settings_writer: None,
            setups: SetupLibrary::default(),
            units: "µm".to_string(),
            drop_note: None,
            drop_supported: true,
            camera: OrbitCamera::default(),
            scene: ShownScene::default(),
            framed: PerRole::default(),
            dialogs: FileDialogs::default(),
            dialog_open: PerRole::default(),
            dialog_tx,
            dialog_rx,
            view_px: [0, 0],
            view_ppp: 1.0,
            view_size: [0.0; 2],
            framed_for: None,
            exports: Exports::default(),
            figure_preview: FigurePreview::default(),
            spots: None,
            marked_spot: None,
            share_beyond: AutoOr::Auto,
            folder_run: None,
            folder_dialog_open: false,
            folder_tx,
            folder_rx,
            folder_note: None,
            folder_voxel: None,
            example_dir: None,
            look_in_sight: ViewMode::Overlay,
            show_frame: false,
            swapped: None,
            dropped_pair: None,
            units_custom: false,
            setup_undo: None,
            scroll_to_export: false,
            show_method: false,
            show_manual: false,
            demo: demo::Demo::default(),
            example_question: false,
        }
    }
}

impl CompareApp {
    pub fn new(cc: &eframe::CreationContext<'_>, settings_path: Option<PathBuf>) -> Self {
        use wgpu::rwh::{HasWindowHandle as _, RawWindowHandle};
        let mut app = CompareApp::with_settings(settings_path);
        app.example_dir = example::default_dir();
        let window = cc.window_handle().map(|w| w.as_raw());
        app.drop_supported = !matches!(window, Ok(RawWindowHandle::Wayland(_)));
        theme::install(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        app.chain.set_waker(move || ctx.request_repaint());
        app
    }

    pub fn with_settings(settings_path: Option<PathBuf>) -> Self {
        let setups_path = settings_path.as_deref().map(setups_path_beside);
        CompareApp::with_paths(settings_path, setups_path)
    }

    pub fn with_paths(settings_path: Option<PathBuf>, setups_path: Option<PathBuf>) -> Self {
        let mut app = CompareApp::default();
        if let Some(path) = &settings_path {
            let settings = load_settings(path);
            app.look = settings.look();
            app.show_numbers = settings.show_numbers;
            app.movie_turn = settings.movie_turn;
            app.names = settings.surface_names;
            app.recent = settings.recent_pairs;
        }
        app.settings_seen = app.settings();
        app.settings_path = settings_path;
        app.setups = SetupLibrary::open(setups_path);
        app
    }

    pub fn set_nudge(&mut self, kind: FitKind, nudge: Nudge) {
        self.chain.set_nudge(kind, nudge, Instant::now());
    }

    pub fn reset_nudge(&mut self) {
        self.chain.reset_nudge(Instant::now());
    }

    pub fn set_voxel(&mut self, requested: f32) {
        self.chain.set_voxel(requested, Instant::now());
    }

    pub fn request_nested_rebuild(&mut self) {
        self.chain.request_nested_rebuild(Instant::now());
    }

    pub fn request_recompare(&mut self) {
        self.chain.request_recompare(Instant::now());
    }

    pub fn open(&mut self, role: Role, path: PathBuf) {
        if self.demo.running() {
            self.leave_demo();
        }
        self.drop_note = None;
        self.chain.open(role, path);
    }

    fn example_folder(&self) -> PathBuf {
        self.example_dir
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("phenomesh-example"))
    }

    pub fn open_example(&mut self) {
        let dir = self.example_folder();
        match example::unpack(&dir) {
            Ok([first, second]) => {
                self.open(Role::Wt, first);
                self.open(Role::Ko, second);
                self.names =
                    SurfaceNames::new(example::SURFACE_NAMES[0], example::SURFACE_NAMES[1]);
            }
            Err(e) => {
                self.drop_note = Some(format!(
                    "The example could not be unpacked into {}: {e}",
                    dir.display()
                ));
            }
        }
    }

    pub fn open_recent(&mut self, pair: &RecentPair) {
        if self.demo.running() {
            self.leave_demo();
        }
        self.drop_note = None;
        for (role, opened) in [Role::Wt, Role::Ko].into_iter().zip(pair.0.iter()) {
            let Opened { path, region } = opened.clone();
            self.chain.open_region(role, path, region);
        }
    }

    fn swapped_files_still_open(&self) -> Option<&Swapped> {
        let open = self.open_paths();
        self.swapped
            .as_ref()
            .filter(|swapped| open.as_ref() == Some(&swapped.files))
    }

    pub fn swap(&mut self) -> Result<(), SwapRefused> {
        let swapped_back = self
            .swapped_files_still_open()
            .is_some_and(|swapped| swapped.names == self.names);
        if !self.chain.swap() {
            let held =
                |role| self.chain.object(role).is_some() || self.chain.opening_file(role).is_some();
            return Err(if held(Role::Wt) || held(Role::Ko) {
                SwapRefused::StillLoading
            } else {
                SwapRefused::NothingOpen
            });
        }
        self.drop_note = None;
        start_pair_sizes_automatic(&mut self.look);
        self.remember_pair();
        self.swapped = match self.open_paths() {
            Some(files) if !swapped_back => Some(Swapped {
                files,
                names: self.names.clone(),
            }),
            _ => None,
        };
        Ok(())
    }

    fn open_paths(&self) -> Option<[PathBuf; 2]> {
        let path = |role| self.chain.object(role).map(|o| o.path.clone());
        Some([path(Role::Wt)?, path(Role::Ko)?])
    }

    fn remember_pair(&mut self) {
        if self.example_is_open() {
            return;
        }
        let opened = |role| {
            let p: &Arc<Prepared> = self.chain.object(role)?;
            Some(Opened::new(&p.path, p.region.as_deref()))
        };
        if let (Some(first), Some(second)) = (opened(Role::Wt), opened(Role::Ko)) {
            recent::remember(&mut self.recent, RecentPair([first, second]));
        }
    }

    pub fn settings(&self) -> Settings {
        let demo::Kept {
            look,
            show_numbers,
            aside_names,
        } = self.demo.kept().unwrap_or(demo::Kept {
            look: self.look,
            show_numbers: self.show_numbers,
            aside_names: None,
        });
        Settings {
            surface_names: aside_names.unwrap_or(&self.names).clone(),
            recent_pairs: self.recent.clone(),
            movie_turn: self.movie_turn,
            ..Settings::new(&look, show_numbers)
        }
    }

    fn sync_settings_save(&mut self) {
        let now = Instant::now();
        let current = self.settings();
        if current != self.settings_seen {
            self.settings_seen = current;
            self.settings_debounce.touch(now);
        }
        if self.settings_debounce.due(now) {
            self.save_settings_now();
        }
    }

    fn save_settings_now(&mut self) {
        let Some(path) = &self.settings_path else {
            return;
        };
        let writer = self
            .settings_writer
            .get_or_insert_with(|| SettingsWriter::for_settings(path.clone()));
        writer.save(self.settings_seen.clone());
    }

    fn flush_settings(&mut self) {
        let current = self.settings();
        if self.settings_debounce.pending() || current != self.settings_seen {
            self.settings_seen = current;
            self.save_settings_now();
        }
        if let Some(writer) = self.settings_writer.as_mut() {
            writer.finish();
        }
    }

    pub fn set_preset(&mut self, preset: Preset) {
        self.look.palette = preset.palette();
    }

    pub fn preset_label(&self) -> &'static str {
        matching_preset(&self.look.palette).label()
    }

    pub fn colour_warning(&self) -> Option<&'static str> {
        too_similar(self.look.palette.wt, self.look.palette.ko).then_some(SIMILAR_COLOURS_WARNING)
    }

    fn scene_bounds(&self) -> Option<(Vec3, Vec3)> {
        let shown = self.chain.shown();
        let (wt, ko) = (shown[Role::Wt], shown[Role::Ko]);
        let wt = wt.map(|p| transformed_bounds(&p.mesh.positions, Mat4::IDENTITY));
        let ko = ko
            .zip(self.chain.ko_model())
            .map(|(p, m)| transformed_bounds(&p.mesh.positions, m));
        wt.into_iter()
            .chain(ko)
            .flatten()
            .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)))
    }

    pub fn caption(&self) -> Option<String> {
        let pose = self.chain.total_pose(self.chain.active())?;
        let mut caption = format!(
            "{} · {}",
            self.shown().subject(&self.names),
            export::fit_caption(self.chain.active(), pose.scale, self.chain.active_nudged())
        );
        let comparisons = self.chain.results().comparisons;
        if let Some(c) = comparisons.filter(|_| self.shown().view() == ViewMode::Nested) {
            let voxel = notation::quantity(
                Some(f64::from(c.key.voxel)),
                Measure::new(Unit::Length, &self.units),
            );
            caption.push_str(&format!(" · voxel size {voxel}"));
        }
        Some(caption)
    }

    fn orientation(&self) -> Orientation {
        let scene = self.chain.object(Role::Wt).and_then(|wt| wt.scene.as_ref());
        Orientation::new(self.camera.view(), scene)
    }

    fn export_gizmo(&self) -> Option<Orientation> {
        self.look.export_gizmo.then(|| self.orientation())
    }

    fn stale_note(&self) -> Option<Status> {
        let error = match self.chain.stale()? {
            Stale::Settling | Stale::Running { .. } => {
                return Some(Status::Progress("updating…".to_string()))
            }
            Stale::Failed(error) => error,
        };
        let failed = "the last compare failed, so this view is out of date.";
        Some(Status::Error(if self.show_numbers {
            format!("{failed} Details under Numbers.")
        } else {
            format!("{failed} {error}")
        }))
    }

    fn shown(&self) -> Shown<'_> {
        self.scene.of(&self.chain, &self.look)
    }

    fn sync_gpu(&mut self, rs: &egui_wgpu::RenderState) {
        self.scene.sync(rs, &self.chain, &self.look);
    }

    #[cfg(test)]
    fn strand_draw(&self) -> StrandDraw {
        self.shown().strands(self.view_ppp)
    }

    fn bases(&self) -> Bases {
        self.shown().bases()
    }

    fn size(&self, option: SizeOption) -> Option<f32> {
        self.shown().size(option)
    }

    fn size_range(&self, option: SizeOption) -> Option<(f32, f32)> {
        self.look.sizes.range(option, &self.bases())
    }

    fn no_overlap(&self) -> bool {
        self.look.view == ViewMode::Nested
            && self
                .chain
                .results()
                .nested
                .is_some_and(|n| n.surfaces.intersection.is_empty())
    }

    #[cfg(test)]
    fn background(&self) -> Background {
        self.shown().background(self.view_ppp, [0.0; 2])
    }

    fn settle_view(&mut self) {
        if !self
            .look
            .view
            .available(self.chain.compared_pair().is_some())
        {
            self.look.view = ViewMode::Overlay;
        }
    }

    fn frame_new_objects(&mut self) {
        let shown = self.chain.shown();
        let appeared = [Role::Wt, Role::Ko]
            .into_iter()
            .any(|r| shown[r].is_some() && !is_same(shown[r], &self.framed[r]));
        if !appeared {
            return;
        }
        self.framed = shown.map(|p| p.map(Arc::downgrade));
        self.fit_camera();
    }

    fn reset_view(&mut self) {
        self.camera = OrbitCamera::default();
        self.fit_camera();
    }

    fn framing_size(&self) -> [f32; 2] {
        self.look
            .export_size
            .fixed()
            .map_or(self.view_size, |size| size.get().map(|v| v as f32))
    }

    fn fit_camera(&mut self) {
        let size = self.framing_size();
        let shown = self.chain.shown();
        let wt = shown[Role::Wt]
            .into_iter()
            .flat_map(|p| p.mesh.positions.iter().copied());
        let ko = shown[Role::Ko]
            .zip(self.chain.ko_model())
            .into_iter()
            .flat_map(|(p, m)| p.mesh.positions.iter().map(move |&v| m.transform_point3(v)));
        if !self
            .camera
            .fit_points_in(wt.chain(ko), size, VIEW_FIT_MARGIN)
        {
            if let Some((lo, hi)) = self.scene_bounds() {
                self.camera.fit_bounds(lo, hi);
            }
        }
        self.framed_for = Some((self.camera, size));
    }

    fn follow_view_size(&mut self) {
        let Some((camera, size)) = self.framed_for else {
            return;
        };
        if camera != self.camera {
            self.framed_for = None;
        } else if size != self.framing_size() {
            self.fit_camera();
        }
    }

    fn view_from(&mut self, axis: Axis) {
        let framed = self.framed_for.is_some_and(|(c, _)| c == self.camera);
        self.camera.preset(axis);
        if framed {
            self.fit_camera();
        }
    }

    pub fn apply_setup(&mut self, name: &str) -> Result<(), SetupRefused> {
        let changes = self.apply_named_setup(name).ok_or_else(|| {
            if self.setups_ready() {
                SetupRefused::NoSuchSetup
            } else {
                SetupRefused::NotCompared
            }
        })?;
        self.rerun_for(changes);
        Ok(())
    }

    pub fn undo_setup(&mut self) -> Result<(), SetupRefused> {
        let changes = self.undo_setup_values().ok_or_else(|| {
            if self.setup_undo.is_some() {
                SetupRefused::PairChanged
            } else {
                SetupRefused::NothingToUndo
            }
        })?;
        self.rerun_for(changes);
        Ok(())
    }

    fn rerun_for(&mut self, changes: setups::Changes) {
        if changes.recompare {
            self.request_recompare();
        }
        if changes.rebuild_glyphs {
            self.request_nested_rebuild();
        }
    }

    pub fn pump(&mut self) {
        if self.exports.poll() {
            self.show_controls = true;
        }
        while let Ok((role, path)) = self.dialog_rx.try_recv() {
            self.dialog_open[role] = false;
            if let Some(path) = path {
                self.open(role, path);
            }
        }
        let now = Instant::now();
        let pair_changed = self.chain.pump(now, |chain, pair_changed| {
            if pair_changed {
                start_pair_sizes_automatic(&mut self.look);
            }
            self.scene.of(chain, &self.look).demand()
        });
        if pair_changed {
            self.remember_pair();
        }
        self.settle_view();
        self.sync_settings_save();
    }

    fn can_run(&self, command: Command, frame: &eframe::Frame) -> bool {
        let rs = frame.wgpu_render_state();
        match command {
            Command::Open(role) => !self.dialog_open[role],
            Command::Swap => self.chain.can_swap(),
            Command::Show(mode) => mode.available(self.chain.compared_pair().is_some()),
            Command::Fit(kind) => {
                self.chain.results().fits.is_some() && self.chain.fit_unavailable(kind).is_none()
            }
            Command::ResetView => self.chain.object(Role::Wt).is_some(),
            Command::ToggleNumbers => true,
            Command::ToggleControls => self.started(),
            Command::ToggleFrame => self.has_frame(),
            Command::ToggleManual => true,
            Command::SaveView => self.readiness(ExportKind::Png, rs).is_ok(),
            Command::SaveFigure => self.readiness(ExportKind::Figure, rs).is_ok(),
            Command::SaveMovie => self.readiness(ExportKind::Movie, rs).is_ok(),
            Command::SaveCsv => self.readiness(ExportKind::Csv, rs).is_ok(),
            Command::SaveStl => self.readiness(ExportKind::Stl, rs).is_ok(),
        }
    }

    fn run(&mut self, command: Command, ctx: &egui::Context, frame: &eframe::Frame) {
        if !self.can_run(command, frame) {
            return;
        }
        let rs = frame.wgpu_render_state();
        match (command, rs) {
            (Command::Open(role), _) => self.pick_file(role, ctx),
            (Command::Swap, _) => {
                let _ = self.swap();
            }
            (Command::Show(mode), _) => self.look.view = mode,
            (Command::Fit(kind), _) => {
                self.chain.select_fit(kind);
            }
            (Command::ResetView, _) => self.reset_view(),
            (Command::ToggleNumbers, _) => self.show_numbers = !self.show_numbers,
            (Command::ToggleControls, _) => self.show_controls = !self.show_controls,
            (Command::ToggleFrame, _) => self.show_frame = !self.show_frame,
            (Command::ToggleManual, _) => self.show_manual = !self.show_manual,
            (Command::SaveView, rs) => self.save(ExportKind::Png, ctx, rs),
            (Command::SaveFigure, rs) => self.save(ExportKind::Figure, ctx, rs),
            (Command::SaveMovie, _) => self.movie_due = Some(MovieNotice::Announced),
            (Command::SaveCsv, rs) => self.save(ExportKind::Csv, ctx, rs),
            (Command::SaveStl, rs) => self.save(ExportKind::Stl, ctx, rs),
        }
        ctx.request_repaint();
    }

    fn shortcuts(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let modal = self.show_method || self.chain.region_choices().iter().any(Option::is_some);
        if ctx.text_edit_focused() || modal {
            return;
        }
        let pressed: Vec<Command> = ctx.input_mut(|i| {
            SHORTCUTS
                .iter()
                .filter(|(shortcut, _)| i.consume_shortcut(shortcut))
                .map(|&(_, command)| command)
                .collect()
        });
        for command in pressed {
            self.run(command, ctx, frame);
        }
        self.camera_keys(ctx);
    }

    fn camera_keys(&mut self, ctx: &egui::Context) {
        if !self.started() || self.demo.running() || ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        use egui::{Key, Modifiers};
        let arrows = [
            (Key::ArrowLeft, egui::vec2(-1.0, 0.0)),
            (Key::ArrowRight, egui::vec2(1.0, 0.0)),
            (Key::ArrowUp, egui::vec2(0.0, -1.0)),
            (Key::ArrowDown, egui::vec2(0.0, 1.0)),
        ];
        let (turn, pan, zoom) = ctx.input_mut(|i| {
            let mut sum = |modifiers, step: f32| {
                arrows.iter().fold(egui::Vec2::ZERO, |sum, &(key, way)| {
                    sum + way * step * i.count_and_consume_key(modifiers, key) as f32
                })
            };
            // Alt first: matching ignores an extra Shift or Alt, as the shortcuts' does.
            let pan = sum(Modifiers::ALT, KEY_PAN_SHARE);
            let turn = sum(Modifiers::SHIFT, KEY_TURN_DEGREES[1])
                + sum(Modifiers::NONE, KEY_TURN_DEGREES[0]);
            let mut presses = |key| i.count_and_consume_key(Modifiers::NONE, key) as f32;
            let zoom = presses(Key::Plus) + presses(Key::Equals) - presses(Key::Minus);
            (turn, pan, zoom)
        });
        if turn != egui::Vec2::ZERO {
            self.camera.orbit_degrees(turn.x, turn.y);
        }
        if pan != egui::Vec2::ZERO {
            self.camera.pan(pan.x, pan.y, 1.0);
        }
        if zoom != 0.0 {
            self.camera.zoom(zoom * KEY_ZOOM_SCROLL);
        }
        if turn != egui::Vec2::ZERO || pan != egui::Vec2::ZERO || zoom != 0.0 {
            ctx.request_repaint();
        }
    }

    fn pick_file(&mut self, role: Role, ctx: &egui::Context) {
        if std::mem::replace(&mut self.dialog_open[role], true) {
            return;
        }
        let tx = self.dialog_tx.clone();
        let ctx = ctx.clone();
        let dialogs = self.dialogs.clone();
        let title = format!("Open {} mesh", self.names.of(role));
        std::thread::spawn(move || {
            let path = dialogs.pick_mesh_blocking(&title);
            let _ = tx.send((role, path));
            ctx.request_repaint();
        });
    }

    fn name_field(&mut self, ui: &mut egui::Ui, role: Role) {
        let id = ui.id().with(("surface_name", role));
        let editing = ui.memory(|m| m.has_focus(id));
        if !editing {
            self.name_drafts[role] = self.names.of(role).to_string();
        }
        let hover = match role {
            Role::Wt => self
                .names
                .fill("The reference: {2} is aligned onto {1}. Click to rename it."),
            Role::Ko => self.names.fill("Aligned onto {1}. Click to rename it."),
        };
        let field = egui::TextEdit::singleline(&mut self.name_drafts[role])
            .id(id)
            .hint_text(names::DEFAULT[role.index()])
            .char_limit(names::MAX_CHARS)
            .desired_width(f32::INFINITY);
        let response = ui.add(field).on_hover_text(hover);
        if response.changed() {
            self.names.set(role, &self.name_drafts[role]);
        }
        let missing = export::unprintable(self.names.of(role));
        if !missing.is_empty() {
            let chars: String = missing.iter().collect();
            warning_label(ui, format!("Figures cannot print {chars}"));
        }
    }

    fn files_section(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        if heading_with_hide(ui, "Files", self.started(), Command::ToggleControls) {
            self.show_controls = false;
        }
        if let Some(note) = &self.drop_note {
            warning_label(ui, note);
        }
        let ctx = ui.ctx().clone();
        for role in [Role::Wt, Role::Ko] {
            ui.add_space(4.0);
            self.name_field(ui, role);
            ui.horizontal(|ui| {
                let open = Command::Open(role);
                let label = "Open…";
                let about = if self.drop_supported {
                    "You can also drop the file on the window"
                } else {
                    ""
                };
                let button = ui.add_enabled(self.can_run(open, frame), egui::Button::new(label));
                if command_hover(button, open, about, "Its file dialog is already open").clicked() {
                    self.run(open, &ctx, frame);
                }
                if self.chain.busy().contains(&role.load_kind()) {
                    spinner_with(ui, &format!("Loading {}", self.names.of(role)));
                } else if let Some(p) = self.chain.object(role) {
                    let shown = elide_to_width(ui, &recent::with_folder(&p.path));
                    let triangles = notation::count(p.mesh.triangles.len() as u64);
                    let (report, _) = report_line(&p.report);
                    ui.label(shown).on_hover_text(format!(
                        "{}\n{triangles} triangles, {report}",
                        p.path.display()
                    ));
                }
            });
            if let Some(path) = self.chain.reading(role) {
                let line = elide_to_width(ui, &format!("Opening {}", recent::with_folder(path)));
                ui.weak(line).on_hover_text(path.display().to_string());
            }
            if let Some(p) = self.chain.object(role).cloned() {
                if let Some(region) = &p.region {
                    let full = format!("Region: {}", display_name(region));
                    ui.label(elide_to_width(ui, &full)).on_hover_text(full);
                }
                if let Some(scene) = &p.scene {
                    let full = scene.summary();
                    let line = elide_to_width_as(ui, &full, egui::TextStyle::Small);
                    ui.label(egui::RichText::new(line).small())
                        .on_hover_text(full);
                }
                if self.chain.can_change_region(role) {
                    let busy = self.chain.busy().contains(&role.load_kind());
                    if ui
                        .add_enabled(!busy, egui::Button::new("Change region…"))
                        .clicked()
                    {
                        self.chain.change_region(role);
                    }
                }
                if let (text, true) = report_line(&p.report) {
                    warning_label(ui, text).on_hover_text(CLOSED_NOTE);
                }
            }
            if let Some(err) = &self.chain.results().file_errors[role] {
                error_label(ui, err);
            }
            if role == Role::Wt {
                ui.add_space(4.0);
                self.swap_button(ui, &ctx, frame);
            }
        }
        if self.names.clash() {
            ui.add_space(4.0);
            warning_label(ui, SAME_NAMES_WARNING);
        }
        if self.chain.atlas_mismatch() {
            ui.add_space(4.0);
            warning_label(
                ui,
                "The two surfaces come from different atlases; 'As exported' compares them in \
                 unrelated frames.",
            );
        }
        if [Role::Wt, Role::Ko]
            .iter()
            .all(|&r| self.chain.object(r).is_some())
        {
            closed_group(ui, "other_files_group", "Other files", |ui| {
                self.other_files(ui, &ctx);
            });
        } else {
            self.other_files(ui, &ctx);
        }
        if let Some(note) = &self.folder_note {
            warning_label(ui, note);
        }
        let title = format!("Units: {}", self.units);
        closed_group(ui, "units_group", title, |ui| {
            let listed = UNITS.contains(&self.units.as_str());
            let custom = self.units_custom || !listed;
            egui::ComboBox::from_id_salt("units_menu")
                .selected_text(if custom {
                    "Custom"
                } else {
                    self.units.as_str()
                })
                .show_ui(ui, |ui| {
                    for unit in UNITS {
                        if ui
                            .selectable_label(!custom && self.units == unit, unit)
                            .clicked()
                        {
                            self.units = unit.to_owned();
                            self.units_custom = false;
                        }
                    }
                    if ui.selectable_label(custom, "Custom").clicked() {
                        self.units_custom = true;
                    }
                });
            if custom {
                ui.add(stable_text_edit(&mut self.units, "units_field"));
            }
            ui.small("The unit of the files' coordinates. It only changes the labels.");
        });
    }

    fn other_files(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.recent_pairs(ui);
        ui.add_space(4.0);
        let busy = self.folder_dialog_open || self.folder_run.as_ref().is_some_and(|r| r.running());
        if ui
            .add_enabled(!busy, egui::Button::new("Compare a folder…"))
            .on_hover_text(
                "Every pair of animals in a folder, one mesh per subfolder, each aligned with the \
                 Rigid fit: to see whether differences between groups stand out from those \
                 within one",
            )
            .clicked()
        {
            self.pick_folder(ctx);
        }
        if self.started()
            && ui
                .button("Try the example")
                .on_hover_text(EXAMPLE_HOVER)
                .clicked()
        {
            self.try_example();
        }
    }

    fn try_example(&mut self) {
        if self.started() && !self.example_is_open() {
            self.example_question = true;
        } else {
            self.open_example();
        }
    }

    fn example_question(&mut self, ctx: &egui::Context) {
        if !self.example_question {
            return;
        }
        let mut answer = None;
        let modal = dialog(ctx, "example_question").show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Open the example?");
            ui.add_space(6.0);
            ui.label(EXAMPLE_QUESTION);
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if primary_button(ui, "Open the example").clicked() {
                    answer = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(false);
                }
            });
        });
        if modal.should_close() {
            answer.get_or_insert(false);
        }
        if let Some(open) = answer {
            self.example_question = false;
            if open {
                self.open_example();
            }
        }
    }

    fn swap_button(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, frame: &eframe::Frame) {
        let swap = Command::Swap;
        let button = ui.add_enabled(self.can_run(swap, frame), egui::Button::new("Swap 1 and 2"));
        let about = self.names.fill(
            "The files trade places, so the file under {2} becomes the reference and the other \
             is aligned onto it. The names and colours stay where they are.",
        );
        let blocked = "Needs a file open, and none loading";
        if command_hover(button, swap, &about, blocked).clicked() {
            self.run(swap, ctx, frame);
        }
        if self.dropped_pair.is_some() && self.dropped_pair == self.open_paths() {
            let first = recent::with_folder(&self.chain.object(Role::Wt).expect("open").path);
            ui.small(self.names.fill(&format!(
                "{first} is {{1}}, the reference: of two dropped files, the first by name goes \
                 there. Swap 1 and 2 if the other should be."
            )));
        }
        if self.swapped_files_still_open().is_some() && !self.names.is_default() {
            let first = file_name(&self.chain.object(Role::Wt).expect("open").path);
            ui.small(self.names.fill(&format!(
                "{first} is now under {{1}}, the reference. The names stayed in place."
            )));
            if ui.small_button("Swap the names too").clicked() {
                let [wt, ko] = [Role::Wt, Role::Ko].map(|role| self.names.of(role).to_string());
                self.names.set(Role::Wt, &ko);
                self.names.set(Role::Ko, &wt);
                self.swapped = None;
            }
        }
    }

    fn recent_pairs(&mut self, ui: &mut egui::Ui) {
        if self.recent.is_empty() {
            return;
        }
        let mut chosen = None;
        closed_group(ui, "recent_pairs_group", "Recent pairs", |ui| {
            for pair in &self.recent {
                let line = elide_to_width(ui, &pair.label());
                if ui.button(line).on_hover_text(pair.paths()).clicked() {
                    chosen = Some(pair.clone());
                }
            }
        });
        if let Some(pair) = chosen {
            self.open_recent(&pair);
        }
    }

    fn pick_folder(&mut self, ctx: &egui::Context) {
        if std::mem::replace(&mut self.folder_dialog_open, true) {
            return;
        }
        let tx = self.folder_tx.clone();
        let ctx = ctx.clone();
        let dialogs = self.dialogs.clone();
        std::thread::spawn(move || {
            let _ = tx.send(dialogs.pick_folder_blocking("Compare every pair in a folder"));
            ctx.request_repaint();
        });
    }

    pub fn compare_folder(&mut self, dir: PathBuf, ctx: &egui::Context) {
        self.folder_note = None;
        let scan = match crate::batch::scan(&dir) {
            Ok(scan) => scan,
            Err(e) => {
                self.folder_note = Some(format!("Could not read {}: {e}", dir.display()));
                return;
            }
        };
        let ctx = ctx.clone();
        self.folder_run = Some(folder::FolderRun::start(dir, scan, move || {
            ctx.request_repaint()
        }));
    }

    fn apply_folder_voxel(&mut self) {
        let Some((paths, voxel)) = &self.folder_voxel else {
            return;
        };
        if self.demo.running() || !self.chain.settled_with_a_surface() {
            return;
        }
        let loaded = [Role::Wt, Role::Ko].map(|r| self.chain.object(r).map(|o| o.path.as_path()));
        let arrived = loaded == [Some(paths[0].as_path()), Some(paths[1].as_path())];
        let voxel = *voxel;
        self.folder_voxel = None;
        if arrived {
            self.chain.set_voxel(voxel, Instant::now());
        }
    }

    fn folder_window(&mut self, ctx: &egui::Context) {
        self.apply_folder_voxel();
        while let Ok(dir) = self.folder_rx.try_recv() {
            self.folder_dialog_open = false;
            if let Some(dir) = dir {
                self.compare_folder(dir, ctx);
            }
        }
        let Some(run) = self.folder_run.as_mut() else {
            return;
        };
        run.poll();
        if run.running() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        let colours = [self.look.palette.wt, self.look.palette.ko]
            .map(|c| egui::Color32::from_rgb(c.0[0], c.0[1], c.0[2]));
        let lut = colormap::lut_sequential(self.look.sequential);
        match folder::window(ctx, run, &self.units, colours, &lut) {
            Some(folder::Action::Close) => self.folder_run = None,
            Some(folder::Action::Open { paths, names }) => {
                self.folder_voxel = run.voxel.map(|v| (paths.clone(), v));
                let [first, second] = paths;
                self.open(Role::Wt, first);
                self.open(Role::Ko, second);
                self.names = SurfaceNames::new(&names[0], &names[1]);
            }
            Some(folder::Action::Save) => {
                let notes = run.csv_notes(&self.units);
                run.save(self.dialogs.clone(), &self.units, &notes);
            }
            Some(folder::Action::SaveMatrix) => {
                let colours = [self.look.palette.wt.0, self.look.palette.ko.0];
                run.save_matrix(
                    self.dialogs.clone(),
                    &self.units,
                    lut,
                    colours,
                    self.look.export_background,
                );
            }
            None => {}
        }
    }

    fn region_pickers(&mut self, ctx: &egui::Context) {
        for role in [Role::Wt, Role::Ko] {
            let Some(choice) = &self.chain.region_choices()[role] else {
                continue;
            };
            let mut action: Option<Option<usize>> = None;
            let offset = PICKER_STAGGER * role.index() as f32;
            egui::Window::new(region_picker_title(&choice.path))
                .id(egui::Id::new(("region_picker", role.index())))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [offset, offset])
                .show(ctx, |ui| {
                    ui.label(format!("Which region to open as {}?", self.names.of(role)));
                    ui.add_space(4.0);
                    egui::Grid::new(("region_rows", role.index()))
                        .striped(true)
                        .num_columns(4)
                        .show(ui, |ui| {
                            for (i, region) in choice.regions.iter().enumerate() {
                                let size = choice.sizes.get(i).copied().unwrap_or(Vec3::ZERO);
                                for cell in region_row(region, size, &self.units) {
                                    ui.label(cell);
                                }
                                if ui.button("Use").clicked() {
                                    action = Some(Some(i));
                                }
                                ui.end_row();
                            }
                        });
                    ui.add_space(4.0);
                    if ui.button("Cancel").clicked() {
                        action = Some(None);
                    }
                });
            match action {
                Some(Some(i)) => self.chain.choose_region(role, i),
                Some(None) => self.chain.cancel_region_choice(role),
                None => {}
            }
        }
    }

    fn alignment_section(&mut self, ui: &mut egui::Ui) {
        section_heading(ui, "Alignment");
        let Some(&fits) = self.chain.results().fits else {
            if self.chain.busy().contains(&JobKind::Align) {
                spinner_with(ui, JobKind::Align.label());
            } else {
                ui.label("Open both surfaces to align them.");
            }
            return;
        };
        ui.label(format!("Fit shown: {}", self.chain.active().label()));
        ui.label(scaled_fit_line(fits[FitKind::Scaled].pose.scale))
            .on_hover_text(self.names.fill(fit_note(FitKind::Scaled)));
        ui.small(
            "Choose the fit on the bar above the 3D view. Rigid keeps size differences; Scaled \
             matches shape only; As exported keeps the files' own coordinates.",
        );
        if let Some(note) = self.chain.results().fit_note {
            warning_label(ui, note);
        }
        closed_group(ui, "fit_details_group", "Fit details", |ui| {
            if let Some(kind) = self.fit_summary(ui, &fits) {
                self.chain.select_fit(kind);
            }
        });
        self.nudge_controls(ui);
    }

    fn active_column(&self) -> usize {
        let active = self.chain.active();
        FitKind::ALL.iter().position(|&k| k == active).unwrap_or(0)
    }

    fn fit_headers(&self, nudged: impl Fn(FitKind) -> bool) -> [egui::RichText; 3] {
        FitKind::ALL.map(|kind| {
            let mut text = kind.label().to_string();
            if nudged(kind) {
                text.push_str(" (nudged)");
            }
            let text = egui::RichText::new(text);
            if kind == self.chain.active() {
                text.strong()
            } else {
                text
            }
        })
    }

    fn fit_table(
        &self,
        ui: &mut egui::Ui,
        nudged: impl Fn(FitKind) -> bool,
    ) -> (PanelTable, Option<FitKind>) {
        let ctx = ui.ctx().clone();
        let choice = |k: usize| {
            let kind = FitKind::ALL[k];
            match self.chain.fit_unavailable(kind) {
                Some(reason) => Err(format!("Not available: {reason}")),
                None => Ok(format!(
                    "Show the {} fit: the 3D view, its caption and the PNGs follow.\n{}",
                    kind.label(),
                    shortcut_text(&ctx, Command::Fit(kind))
                )),
            }
        };
        let (table, clicked) =
            PanelTable::choosing(ui, self.fit_headers(nudged), self.active_column(), &choice);
        (table, clicked.map(|k| FitKind::ALL[k]))
    }

    fn fit_summary(&self, ui: &mut egui::Ui, fits: &PerFit<AlignResult>) -> Option<FitKind> {
        let measure = |unit| Measure::new(unit, &self.units);
        let (mut table, clicked) = self.fit_table(ui, |k| is_nudged(&self.chain.nudge(k)));
        let poses = self.chain.total_poses().unwrap_or(fits.map(|f| f.pose));
        table.row(ui, "Rotation", |ui, k| {
            let angle = poses[FitKind::ALL[k]].rotation_angle_deg();
            ui.label(notation::quantity(Some(angle), measure(Unit::Degrees)));
        });
        for (axis, name) in ["Translation x", "Translation y", "Translation z"]
            .into_iter()
            .enumerate()
        {
            let along = FitKind::ALL.map(|kind| Some(poses[kind].translation[axis]));
            let texts = notation::row(&along, Unit::Length);
            table.row(ui, name, |ui, k| {
                let text = texts[k].clone().unwrap_or_default();
                ui.label(notation::with_unit(text, measure(Unit::Length)));
            });
        }
        if let Some(offsets) = self.chain.centroid_offsets() {
            table
                .row(ui, "Centroid offset", |ui, k| {
                    let offset = offsets[FitKind::ALL[k]];
                    ui.label(notation::quantity(Some(offset), measure(Unit::Length)));
                })
                .on_hover_text(
                    self.names
                        .fill("Distance from {1}'s volume centroid to the aligned {2}'s"),
                );
        }
        table
            .row(ui, ICP_RMS_LABEL, |ui, k| {
                let rms = fits[FitKind::ALL[k]].icp_rms;
                ui.label(notation::quantity(rms, measure(Unit::Length)));
            })
            .on_hover_text(ICP_RMS_NOTE);
        table
            .row(ui, "Start", |ui, k| {
                ui.style_mut().override_text_style = None;
                ui.label(candidate_label(fits[FitKind::ALL[k]].candidate))
                    .on_hover_text(self.names.fill(START_NOTE));
            })
            .on_hover_text(self.names.fill(START_NOTE));
        clicked
    }

    fn nudge_controls(&mut self, ui: &mut egui::Ui) {
        let kind = self.chain.active();
        let mut nudge = self.chain.nudge(kind);
        subheading(ui, format!("Nudge the {} fit", kind.label()));
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label("Rotate");
            for (angle, axis) in nudge.rot_deg.iter_mut().zip(["X", "Y", "Z"]) {
                let drag = egui::DragValue::new(angle)
                    .speed(0.2)
                    .prefix(format!("{axis} "))
                    .suffix("°");
                changed |= stable_ids(ui, ("nudge_rotate", axis), |ui| ui.add(drag)).changed();
            }
        });
        ui.horizontal(|ui| {
            ui.label("Shift");
            for (shift, axis) in nudge.shift.iter_mut().zip(["X", "Y", "Z"]) {
                let drag = egui::DragValue::new(shift)
                    .speed(0.5)
                    .prefix(format!("{axis} "));
                changed |= stable_ids(ui, ("nudge_shift", axis), |ui| ui.add(drag)).changed();
            }
        });
        ui.small(format!(
            "Rotation turns {} about its own centre; shifts are in {}.",
            self.names.of(Role::Ko),
            self.units
        ));
        if changed {
            self.set_nudge(kind, nudge);
        }
        ui.horizontal(|ui| {
            let hover = if refine_available(kind) {
                &self
                    .names
                    .fill("Run ICP for this fit starting from where {2} is now")
            } else {
                NO_REFINE_AS_EXPORTED
            };
            if ui
                .add_enabled(
                    self.chain.refine_enabled(),
                    egui::Button::new("Refine from here"),
                )
                .on_hover_text(hover)
                .on_disabled_hover_text(hover)
                .clicked()
            {
                self.chain.refine_from_here();
            }
            if ui
                .add_enabled(is_nudged(&nudge), egui::Button::new("Reset"))
                .on_hover_text("Back to the automatic fit")
                .clicked()
            {
                self.reset_nudge();
            }
        });
    }

    fn view_section(&mut self, ui: &mut egui::Ui) {
        section_heading(ui, &format!("View: {}", self.look.view.label()));
        let open = [Role::Wt, Role::Ko]
            .iter()
            .any(|&r| self.chain.object(r).is_some());
        ui.add_enabled_ui(open, |ui| self.look_and_display(ui));
        self.grid_controls(ui);
        closed_group(ui, "colours_group", "Colours", |ui| self.colours(ui));
        if let Some(warning) = self.colour_warning() {
            warning_label(ui, warning);
        }
    }

    fn look_and_display(&mut self, ui: &mut egui::Ui) {
        let top = ui.cursor().top();
        subheading(ui, "Look");
        self.look_controls(ui);
        if self.look_in_sight != self.look.view {
            self.look_in_sight = self.look.view;
            let look =
                egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=ui.cursor().top());
            ui.scroll_to_rect(look, None);
        }
        subheading(ui, "Display");
        let smooth = ui.checkbox(&mut self.look.smooth_surfaces, "Smooth surfaces");
        demo::mark(&smooth, demo::Target::Smooth);
        smooth.on_hover_text("Display only: numbers, colours, glyphs and STL files are unchanged");
        ui.checkbox(&mut self.look.checkerboard, "Checkerboard background")
            .on_hover_text(
                "Dark grey squares behind the surfaces, in the 3D view and the PNGs alike. They \
                 are drawn into the PNGs: the PNGs have no transparent pixels.",
            );
        ui.checkbox(&mut self.look.show_gizmo, "Show orientation")
            .on_hover_text(
                self.names
                    .fill("The axes of {1}'s frame in the 3D view's bottom-right corner"),
            );
        let heat_map = matches!(self.look.view, ViewMode::Distance | ViewMode::Thickness);
        if heat_map && self.look.surface_pattern != SurfacePattern::None {
            let title = format!("Surface pattern: {}", self.look.surface_pattern.label());
            closed_group(ui, "pattern_in_heat_map", title, |ui| {
                self.pattern_menu(ui);
                self.pattern_controls(ui);
            });
            ui.small(
                "Heat maps are never patterned: in this view only the figure panel's top tiles \
                 show it.",
            );
        } else {
            self.pattern_menu(ui);
            self.pattern_controls(ui);
        }
    }

    fn pattern_menu(&mut self, ui: &mut egui::Ui) {
        named_combo(
            ui,
            "surface_pattern",
            "Surface pattern",
            self.look.surface_pattern.label(),
            "Display only: darkens alternate cells or bands of the surfaces, fixed in space, so \
             the 3D shape reads in a 2D image. Colours keep their hue; heat maps are never \
             patterned",
            |ui| {
                for pattern in SurfacePattern::ALL {
                    ui.selectable_value(&mut self.look.surface_pattern, pattern, pattern.label());
                }
            },
        );
    }

    fn pattern_controls(&mut self, ui: &mut egui::Ui) {
        if self.look.surface_pattern == SurfacePattern::None {
            return;
        }
        if let Some(slider) = self.size_slider(ui, SizeOption::PatternSize, true) {
            slider.on_hover_text("Width of a cell or band");
            if self.look.sizes.pattern_size.is_set()
                && ui
                    .small_button("Automatic")
                    .on_hover_text(self.names.fill("A tenth of {1}'s largest extent"))
                    .clicked()
            {
                self.look.sizes.pattern_size = AutoOr::Auto;
            }
        }
        let mut contrast = self.look.pattern_contrast.get();
        let slider = fraction_slider(&mut contrast);
        if named_slider(ui, "pattern_contrast", "Pattern contrast", true, slider).changed() {
            self.look.pattern_contrast =
                UnitInterval::new(contrast).unwrap_or(self.look.pattern_contrast);
        }
        if self.look.surface_pattern == SurfacePattern::Stripes {
            let about = self
                .names
                .fill("The direction the bands run across; the long axis is {1}'s");
            let selected = self.look.stripe_axis.label();
            named_combo(ui, "stripe_axis", "Stripe axis", selected, &about, |ui| {
                for axis in StripeAxis::ALL {
                    ui.selectable_value(&mut self.look.stripe_axis, axis, axis.label());
                }
            });
        }
    }

    fn look_controls(&mut self, ui: &mut egui::Ui) {
        match self.look.view {
            ViewMode::Overlay => {
                let look = &mut self.look.overlay;
                let names = &self.names;
                for (show, opacity, name) in [
                    (&mut look.show_wt, &mut look.wt_opacity, names.of(Role::Wt)),
                    (&mut look.show_ko, &mut look.ko_opacity, names.of(Role::Ko)),
                ] {
                    ui.checkbox(show, format!("Show {name}"));
                    let slider = fraction_slider(opacity);
                    let enabled = *show;
                    let label = format!("{name} opacity");
                    named_slider(ui, ("opacity", name), label, enabled, slider);
                }
            }
            ViewMode::Distance => self.distance_look(ui),
            ViewMode::Thickness => self.thickness_look(ui),
            ViewMode::Nested => self.nested_look_ui(ui),
        }
    }

    fn grid_controls(&mut self, ui: &mut egui::Ui) {
        let Some(voxel) = self.chain.current_voxel() else {
            return;
        };
        subheading(ui, "Grid");
        let Some(default) = self.chain.wt_default_voxel() else {
            return;
        };
        let (lo, hi) = crate::grid::voxel_range(default);
        let mut edit = voxel;
        let drag = egui::DragValue::new(&mut edit)
            .range(lo..=hi)
            .speed(default * 0.02)
            .fixed_decimals(notation::significant_places(f64::from(voxel)))
            .suffix(format!(" {}", self.units));
        let changed = ui
            .horizontal(|ui| {
                ui.label("Voxel size");
                stable_ids(ui, "voxel_size", |ui| ui.add(drag))
                    .on_hover_text({
                        let [default, lo, hi] = [default, lo, hi].map(|v| {
                            notation::quantity(
                                Some(f64::from(v)),
                                Measure::new(Unit::Length, &self.units),
                            )
                        });
                        format!("Default {default}; allowed {lo} to {hi}")
                    })
                    .changed()
            })
            .inner;
        if changed {
            self.set_voxel(edit);
        }
        match self.chain.results().grid {
            Some(Ok(spec)) => {
                let cells: u64 = spec.dims.iter().map(|&d| u64::from(d)).product();
                ui.label(format!("{} cells", notation::count(cells)));
            }
            Some(Err(e)) => error_label(ui, e.to_string()),
            None => {}
        }
        if let Some(e) = self.chain.results().voxel_error {
            error_label(ui, format!("voxel size not applied. {e}"));
        }
        if let Some(warning) = self.chain.voxel_warning() {
            warning_label(ui, warning);
        }
    }

    fn distance_look(&mut self, ui: &mut egui::Ui) {
        let default = self.shown().scalars().map_or(0.0, |s| s.extent);
        let look = &mut self.look.distance;
        let names = [Role::Wt, Role::Ko].map(|role| self.names.of(role));
        radio_group(ui, "Show on:", &names, |ui| {
            ui.radio_value(&mut look.show, Role::Wt, names[0]);
            ui.radio_value(&mut look.show, Role::Ko, names[1]);
        });
        let base = DistanceLook::base(default);
        let mut range = look.in_units(default).0.or(default);
        let most = (2.0 * default).max(range).max(1e-3);
        let slider = length_slider(&mut range, 0.0..=most, &self.units);
        let range_changed = named_slider(ui, "distance_range", "Range ±", true, slider).changed();
        let mut spacing = look.in_units(default).1.length().or(range / 5.0);
        let slider = length_slider(&mut spacing, 0.0..=range.max(1e-3), &self.units);
        let spacing_changed = named_slider(ui, "contour_spacing", "Contour spacing", true, slider)
            .on_hover_text("0 switches contour lines off")
            .changed();
        if look.spacing == Size::Auto && !spacing_changed {
            spacing = range / 5.0;
        }
        if look.locked.is_some() && (range_changed || spacing_changed) {
            look.locked = Some([range, spacing]);
        } else {
            if range_changed {
                look.range = Size::relative(AutoOr::Set(range), base);
            }
            if spacing_changed {
                look.spacing = Size::relative(AutoOr::Set(spacing), base);
            }
        }
        ui.horizontal_wrapped(|ui| {
            let mut locked = look.locked.is_some();
            let lock = ui
                .checkbox(&mut locked, "Lock range")
                .on_hover_text(format!(
                "Keeps ± {} and this contour spacing for every fit, pair and setup, so figures \
                 share one colour scale. Off, the range follows each one's own distances.",
                notation::quantity(Some(f64::from(range)), Measure::new(Unit::Length, &self.units)),
            ));
            if lock.changed() {
                look.locked = locked.then_some([range, spacing]);
                look.range = Size::relative(AutoOr::Set(range), base);
                if look.spacing != Size::Auto {
                    look.spacing = Size::relative(AutoOr::Set(spacing), base);
                }
            }
            let custom = look.range != Size::Auto || look.spacing != Size::Auto;
            if look.locked.is_none() && custom && ui.small_button("Automatic range").clicked() {
                look.range = Size::Auto;
                look.spacing = Size::Auto;
            }
        });
        if look.locked.is_none() {
            ui.small(
                "The range follows each fit and pair; lock it so figures share one colour scale.",
            );
        }
        other_surface_slider(ui, &mut look.other_opacity);
    }

    fn thickness_look(&mut self, ui: &mut egui::Ui) {
        let look = &mut self.look.thickness;
        let names = &self.names;
        let difference = names.fill("Difference ({1} − {2})");
        let options = [names.of(Role::Wt), names.of(Role::Ko), &difference];
        radio_group(ui, "Show:", &options, |ui| {
            ui.radio_value(&mut look.mode, ThicknessMode::Wt, options[0]);
            ui.radio_value(&mut look.mode, ThicknessMode::Ko, options[1]);
            let choice = ui.radio_value(&mut look.mode, ThicknessMode::Difference, options[2]);
            demo::mark(&choice, demo::Target::ThicknessDifference);
        });
        other_surface_slider(ui, &mut look.other_opacity);
    }

    fn nested_look_ui(&mut self, ui: &mut egui::Ui) {
        let look = &mut self.look.nested;
        radio_group(
            ui,
            "Style:",
            &NestedMode::ALL.map(NestedMode::label),
            |ui| {
                for mode in NestedMode::ALL {
                    let choice = ui.radio_value(&mut look.mode, mode, mode.label());
                    demo::mark(&choice, demo::Target::NestedStyle(mode));
                }
            },
        );
        if let Some(note) = self.chain.flow_note() {
            warning_label(ui, note);
        }
        let look = &mut self.look.nested;
        if look.mode == NestedMode::SeeThrough {
            let slider = fraction_slider(&mut look.union_opacity);
            named_slider(ui, "union_opacity", "Union opacity", true, slider);
        }
        ui.checkbox(&mut self.look.nested.outline, "Outline patches")
            .on_hover_text("A thin dark line where the union's patches meet");
        ui.checkbox(&mut self.look.nested.show_crosses, "Show crosses")
            .on_hover_text(self.names.fill(
                "\"+\" marks on the {1}-outside and {2}-outside patches, in the other \
                     surface's colour",
            ));
        closed_group(ui, "glyph_details", "Glyph details", |ui| {
            self.glyph_details(ui);
        });
    }

    fn glyph_details(&mut self, ui: &mut egui::Ui) {
        let glyph_spacing = self.size_slider(ui, SizeOption::GlyphSpacing, true);
        if glyph_spacing.is_some_and(|slider| {
            slider
                .on_hover_text(
                    "Distance between glyphs, the lines run from each surface's own patches to \
                     where the two overlap; changing it rebuilds the glyphs only",
                )
                .changed()
        }) {
            self.request_nested_rebuild();
        }
        if self.look.sizes.glyph_spacing.is_set() && ui.small_button("Automatic spacing").clicked()
        {
            self.look.sizes.glyph_spacing = AutoOr::Auto;
            self.request_nested_rebuild();
        }
        if let Some(slider) = self.size_slider(ui, SizeOption::MaxGap, true) {
            slider.on_hover_text(
                "Longest gap a glyph may bridge to the overlap, measured straight (a curved one \
                 may run twice as long); changing it only re-filters the glyphs",
            );
        }
        if self.look.sizes.max_gap.is_set() && ui.small_button("Default max gap").clicked() {
            self.look.sizes.max_gap = AutoOr::Auto;
        }
        self.cross_controls(ui);
    }

    fn cross_controls(&mut self, ui: &mut egui::Ui) {
        let enabled = self.look.nested.show_crosses;
        if self
            .size_slider(ui, SizeOption::CrossSize, enabled)
            .is_none()
        {
            return;
        }
        if let Some(slider) = self.size_slider(ui, SizeOption::CrossSpacing, enabled) {
            slider.on_hover_text("Distance between crosses");
        }
        let custom =
            self.look.sizes.cross_size != Size::Auto || self.look.sizes.cross_spacing != Size::Auto;
        if custom
            && ui
                .add_enabled(enabled, egui::Button::new("Automatic").small())
                .on_hover_text("Size 0.4 × the glyph spacing, spacing the glyph spacing")
                .clicked()
        {
            self.look.sizes.cross_size = Size::Auto;
            self.look.sizes.cross_spacing = Size::Auto;
        }
    }

    fn size_slider(
        &mut self,
        ui: &mut egui::Ui,
        option: SizeOption,
        enabled: bool,
    ) -> Option<egui::Response> {
        let (lo, hi) = self.size_range(option)?;
        let mut length = self.size(option)?;
        let slider = length_slider(&mut length, lo..=hi, &self.units)
            .logarithmic(option != SizeOption::CrossSize);
        let response = named_slider(ui, option.key(), option.label(), enabled, slider);
        if response.changed() {
            let bases = self.bases();
            self.look.sizes.set(option, length, &bases);
        }
        Some(response)
    }

    fn colours(&mut self, ui: &mut egui::Ui) {
        let matching = matching_preset(&self.look.palette);
        let mut picked = None;
        named_combo(
            ui,
            "colour_preset",
            "Preset",
            self.preset_label(),
            "",
            |ui| {
                for preset in Preset::ALL {
                    if ui
                        .selectable_label(matching == PaletteChoice::Preset(preset), preset.label())
                        .clicked()
                    {
                        picked = Some(preset);
                    }
                }
                if matching == PaletteChoice::Custom {
                    ui.add_enabled_ui(false, |ui| {
                        ui.selectable_label(true, PaletteChoice::Custom.label())
                    });
                }
            },
        );
        if let Some(preset) = picked {
            self.set_preset(preset);
        }
        let palette = &mut self.look.palette;
        let names = &self.names;
        ui.horizontal_wrapped(|ui| {
            for (colour, key, name) in [
                (&mut palette.wt, "wt", names.of(Role::Wt)),
                (&mut palette.ko, "ko", names.of(Role::Ko)),
                (&mut palette.overlap, "overlap", "Overlap"),
            ] {
                let label = egui::WidgetText::from(name).into_galley(
                    ui,
                    Some(egui::TextWrapMode::Extend),
                    f32::INFINITY,
                    egui::TextStyle::Body,
                );
                let spacing = ui.spacing();
                let swatch_and_label = spacing.interact_size.x + spacing.item_spacing.x;
                if swatch_and_label + label.size().x > ui.available_size_before_wrap().x {
                    ui.end_row();
                }
                stable_ids(ui, ("colour", key), |ui| {
                    ui.color_edit_button_srgb(&mut colour.0)
                })
                .on_hover_text(format!("{name} colour"));
                ui.label(label);
            }
        });
        ui.horizontal(|ui| {
            ui.label("Lines:");
            let by_animal = palette.lines == LineMode::ByAnimal;
            if ui.radio(by_animal, "by surface").clicked() {
                palette.lines = LineMode::ByAnimal;
            }
            if ui.radio(!by_animal, "fixed").clicked() && by_animal {
                palette.lines = LineMode::Fixed(DEFAULT_FIXED_LINE);
            }
            if let LineMode::Fixed(colour) = &mut palette.lines {
                stable_ids(ui, "line_colour", |ui| {
                    ui.color_edit_button_srgb(&mut colour.0)
                })
                .on_hover_text("Line colour");
            }
        });
        let selected = self.look.diverging.label();
        let about = "Distance and thickness difference";
        named_combo(
            ui,
            "diverging_scale",
            "Diverging scale",
            selected,
            about,
            |ui| {
                for scale in DivergingScale::ALL {
                    let item = ui.selectable_value(&mut self.look.diverging, scale, scale.label());
                    if let Some(caveat) = scale.caveat() {
                        item.on_hover_text(caveat);
                    }
                }
            },
        );
        let selected = self.look.sequential.label();
        named_combo(
            ui,
            "sequential_scale",
            "Sequential scale",
            selected,
            "Thickness",
            |ui| {
                for scale in SequentialScale::ALL {
                    ui.selectable_value(&mut self.look.sequential, scale, scale.label());
                }
            },
        );
    }

    fn setups(&mut self, ui: &mut egui::Ui) {
        let ready = self.setups_ready();
        let selected = self.setups.selected().map(str::to_owned);
        let mut picked = None;
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(selected.is_some(), egui::Button::new("Delete…"))
                    .on_hover_text("Asks before deleting the picked setup")
                    .clicked()
                {
                    if let Some(name) = &selected {
                        self.setups.request_delete(name);
                    }
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let setups = &self.setups;
                    egui::ComboBox::from_id_salt("setup_list")
                        .wrap()
                        .selected_text(selected.as_deref().unwrap_or(if setups.list().is_empty() {
                            "No setups saved"
                        } else {
                            "Pick a setup"
                        }))
                        .show_ui(ui, |ui| {
                            for setup in setups.list() {
                                let name = Some(setup.name.as_str());
                                if ui
                                    .selectable_label(setups.selected() == name, &setup.name)
                                    .clicked()
                                {
                                    picked = Some(name.map(str::to_owned));
                                }
                            }
                        });
                });
            });
        });
        if let Some(name) = picked {
            self.setups.select(name);
        }
        let selected = self.setups.selected().map(str::to_owned);
        let some = selected.is_some();
        let save_blocked = self.setup_save_blocked();
        ui.horizontal(|ui| {
            let apply = ui
                .add_enabled(ready && selected.is_some(), egui::Button::new("Apply"))
                .on_hover_text("Colours, view, sizes (scaled to this pair), fit and camera")
                .on_disabled_hover_text(if ready {
                    "Pick a setup first"
                } else {
                    setups::NEEDS_COMPARED_PAIR
                });
            if apply.clicked() {
                if let Some(name) = &selected {
                    let _ = self.apply_setup(name);
                }
            }
            if ui
                .add_enabled(save_blocked.is_none() && some, egui::Button::new("Update"))
                .on_hover_text("Overwrite the picked setup with the current state")
                .on_disabled_hover_text(save_blocked.unwrap_or("Pick a setup first"))
                .clicked()
            {
                if let Some(name) = &selected {
                    self.request_setup_update(name);
                }
            }
            if ui.add_enabled(some, egui::Button::new("Rename…")).clicked() {
                self.setups.start_rename();
            }
        });
        let mut done = None;
        if let Some(to) = self.setups.rename_draft_mut() {
            ui.horizontal_wrapped(|ui| {
                ui.add(stable_text_edit(to, "setup_rename_field").desired_width(140.0));
                if ui.button("OK").clicked() {
                    done = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    done = Some(false);
                }
            });
        }
        match done {
            Some(true) => self.setups.submit_rename(),
            Some(false) => self.setups.cancel_rename(),
            None => {}
        }
        ui.horizontal(|ui| {
            ui.add(
                stable_text_edit(self.setups.new_name_mut(), "setup_name_field")
                    .hint_text("New setup name")
                    .desired_width(140.0),
            );
            let save = ui
                .add_enabled(save_blocked.is_none(), egui::Button::new("Save as new"))
                .on_disabled_hover_text(save_blocked.unwrap_or_default());
            if save.clicked() {
                self.save_new_setup();
            }
        });
        if let Some(confirm) = self.setups.confirm().cloned() {
            warning_label(ui, confirm.question());
            ui.horizontal(|ui| {
                if ui.button(confirm.action()).clicked() {
                    self.answer_setup_confirm(true);
                }
                if ui.button("Cancel").clicked() {
                    self.answer_setup_confirm(false);
                }
            });
        }
        if let Some(status) = self.setups.status() {
            ui.small(status);
        }
        if let Some(name) = self.undoable_setup() {
            let about =
                format!("Puts back the colours, view, sizes, fit and camera '{name}' replaced");
            if ui.small_button("Undo").on_hover_text(about).clicked() {
                let _ = self.undo_setup();
            }
        }
    }

    fn results_stale(&self) -> bool {
        self.chain.stale().is_some()
    }

    fn numbers_stale(&self) -> bool {
        self.chain.stale().is_some_and(Stale::numbers)
    }

    fn export_state(&self, rs: Option<&egui_wgpu::RenderState>) -> ExportState {
        ExportState {
            now: SystemTime::now(),
            stale: self.results_stale(),
            gpu: rs.is_some(),
            max_side: max_png_side(rs),
            view_px: self.view_px,
            size: self.look.export_size,
            movie_turn: self.movie_turn,
            run: self.export_run(),
        }
    }

    fn export_run(&self) -> Option<Run> {
        let pair = self.chain.compared_pair()?;
        let comparisons = Arc::clone(pair.comparisons);
        let nested = self
            .chain
            .results()
            .nested
            .filter(|n| n.comparisons.is_current(&comparisons))
            .map(|n| Arc::clone(&n.surfaces));
        let pixels_per_point = self.look.export_size.pixels_per_point(self.view_ppp);
        let frame = self
            .shown()
            .frame(pixels_per_point, [0.0; 2], &self.units, &self.names);
        Some(Run {
            wt: Arc::clone(pair.wt),
            ko: Arc::clone(pair.ko),
            names: self.names.clone(),
            comparisons,
            units: self.units.clone(),
            active: pair.active,
            pose: self.chain.total_pose(pair.active)?,
            nested,
            view: ViewDraw {
                camera: self.camera,
                pixels_per_point,
                layers: frame.layers,
                strands: frame.strands,
                background: self.look.export_background.render(frame.background),
                caption: self.caption()?,
                bar: frame.bar,
                key: frame.key,
                orientation: self.export_gizmo(),
                markers: self.export_markers(),
                scale_bar: self.look.export_scale_bar,
            },
        })
    }

    fn readiness(
        &self,
        kind: ExportKind,
        rs: Option<&egui_wgpu::RenderState>,
    ) -> Result<(), Refusal> {
        self.exports.readiness(kind, &self.export_state(rs))
    }

    #[cfg(test)]
    fn csv_request(&self) -> Option<CsvRequest> {
        self.export_state(None).csv()
    }

    #[cfg(test)]
    fn stl_request(&self) -> Option<StlRequest> {
        self.export_state(None).stl()
    }

    #[cfg(test)]
    fn png_picture(&mut self, kind: ExportKind, rs: &egui_wgpu::RenderState) -> Option<Picture> {
        let plan = self.synced_export_state(Some(rs)).plan(kind)?;
        plan.render(rs, self.scene.renderer_mut()?)
    }

    #[cfg(test)]
    fn screenshot_request(
        &mut self,
        rs: &egui_wgpu::RenderState,
    ) -> Option<export::ScreenshotRequest> {
        match self.png_picture(ExportKind::Png, rs)? {
            Picture::View(view) => Some(*view),
            Picture::Figure(_) => None,
        }
    }

    #[cfg(test)]
    fn figure_request(&mut self, rs: &egui_wgpu::RenderState) -> Option<export::FigureRequest> {
        match self.png_picture(ExportKind::Figure, rs)? {
            Picture::Figure(figure) => Some(*figure),
            Picture::View(_) => None,
        }
    }

    fn save(&mut self, kind: ExportKind, ctx: &egui::Context, rs: Option<&egui_wgpu::RenderState>) {
        let state = self.synced_export_state(rs);
        let ctx = ctx.clone();
        self.exports.save(
            kind,
            &state,
            rs.zip(self.scene.renderer_mut()),
            self.dialogs.clone(),
            move || ctx.request_repaint(),
        );
    }

    fn export_section(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) -> ExportFocus {
        section_heading(ui, "Export");
        if std::mem::take(&mut self.scroll_to_export) {
            ui.scroll_to_cursor(Some(egui::Align::TOP));
        }
        ui.add_space(4.0);
        let rs = frame.wgpu_render_state();
        let png = ui.scope(|ui| self.png_controls(ui, frame));
        let png = png.inner || ui.rect_contains_pointer(png.response.rect);
        let turn = ui
            .horizontal(|ui| {
                ui.label("Movie turn");
                for turn in export::MovieTurn::ALL {
                    ui.radio_value(&mut self.movie_turn, turn, turn.label());
                }
            })
            .response
            .on_hover_text(
                "How long the movie takes to turn the surfaces once all the way round. Three \
                 seconds suits a quick look; six or twelve leave a room time to read the colours.",
            );
        let movie = turn.contains_pointer();
        closed_group(ui, "figure_preview", "Figure panel preview", |ui| {
            let state = self.synced_export_state(rs);
            self.figure_preview
                .ui(ui, &state, rs.zip(self.scene.renderer_mut()));
        });
        closed_group(ui, "setups_group", "Setups", |ui| self.setups(ui));
        ExportFocus { png, movie }
    }

    fn png_controls(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) -> bool {
        let size_menu_open = self.png_size_controls(ui, max_png_side(frame.wgpu_render_state()));
        ui.horizontal(|ui| {
            ui.label("PNG background");
            for background in ExportBackground::ALL {
                ui.radio_value(
                    &mut self.look.export_background,
                    background,
                    background.label(),
                );
            }
        })
        .response
        .on_hover_text(
            "White suits a printed page: the text, the colour bar and the key turn dark to \
             match. The 3D view on screen stays dark.",
        );
        ui.checkbox(
            &mut self.look.export_gizmo,
            "Include orientation in exports",
        )
        .on_hover_text("The axes on the 3D view PNG and on the figure's bottom panel");
        ui.checkbox(&mut self.look.export_markers, "Include markers in exports")
            .on_hover_text(
                "The Distance view's numbered largest differences, on the 3D view PNG and on the \
             figure's bottom panel",
            );
        ui.checkbox(
            &mut self.look.export_scale_bar,
            "Include a scale bar in exports",
        )
        .on_hover_text(
            "A round length in the top right corner of the 3D view PNG and of the figure's \
             bottom panel. The view is in perspective, so it holds at the depth of the view's \
             centre only. PNGs under 480 pt wide have none.",
        );
        size_menu_open
    }

    fn save_buttons(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) -> ExportFocus {
        let ctx = ui.ctx().clone();
        let rs = frame.wgpu_render_state();
        let state = self.export_state(rs);
        let png = state.png();
        let pixels = |[w, h]: [u32; 2]| format!("{w} × {h} px");
        let on_summary = if let Some(size) = png {
            let mut parts = vec![
                pixels(size),
                self.look.export_background.label().to_lowercase(),
            ];
            if self.look.export_gizmo {
                parts.push("orientation".to_string());
            }
            if self.look.export_markers && self.shown_spots().is_some() {
                parts.push("markers".to_string());
            }
            if self.look.export_scale_bar {
                let wide = size[0] as f32 / self.look.export_size.annotation_scale(size)
                    >= export::SCALE_BAR_MIN_WIDTH_PT;
                parts.push(
                    if wide {
                        "scale bar"
                    } else {
                        "no scale bar: too narrow"
                    }
                    .to_string(),
                );
            }
            if self.look.export_size.labels_crowd(size) {
                parts.push("small: labels may cover the surfaces".to_string());
            }
            let summary = egui::Label::new(
                egui::RichText::new(format!("PNGs: {}", parts.join(", ")))
                    .small()
                    .color(theme::TEXT_WEAK),
            )
            .sense(egui::Sense::click())
            .selectable(false);
            let response = ui
                .add(summary)
                .on_hover_text("Set under Export; click to go there")
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if response.clicked() {
                self.scroll_to_export = true;
            }
            response.contains_pointer()
        } else {
            false
        };
        let view_hover = png.map_or_else(String::new, |size| {
            format!(
                "The 3D view with its caption, colour bar and orientation: {}",
                pixels(size)
            )
        });
        let figure_hover = png.map_or_else(String::new, |size| {
            format!(
                "{} and {} side by side above the 3D view, on {}: {}",
                self.names.of(Role::Wt),
                self.names.of(Role::Ko),
                self.look.export_background.label().to_lowercase(),
                pixels(export::figure_layout(size).canvas)
            )
        });
        let stl_about = self.names.fill(
            "STL files of {2} where the fit puts it, and of the two surfaces' intersection \
                 and union. They are in {1}'s coordinates, and the {2} mesh includes the nudge.",
        );
        let movie_hover = png.map_or_else(String::new, |size| {
            let ([w, h], _) = export::movie_size(size);
            format!(
                "The 3D view turning once all the way round, as an MP4 video that plays anywhere: \
                 {w} × {h} px, {} seconds. Movie turn, under Export, sets how long.",
                self.movie_turn.seconds()
            )
        });
        let saves = ui.horizontal_wrapped(|ui| {
            let mut on_saves = ExportFocus::default();
            for (command, kind, text, hover) in [
                (
                    Command::SaveView,
                    ExportKind::Png,
                    "Save 3D view…",
                    view_hover,
                ),
                (
                    Command::SaveFigure,
                    ExportKind::Figure,
                    "Save figure panel…",
                    figure_hover,
                ),
                (
                    Command::SaveMovie,
                    ExportKind::Movie,
                    "Save movie…",
                    movie_hover,
                ),
            ] {
                let mut readiness = self.exports.readiness(kind, &state);
                if kind == ExportKind::Movie && self.movie_due.is_some() {
                    readiness = Err(Refusal::Busy);
                }
                let button = ui.add_enabled(readiness.is_ok(), egui::Button::new(text));
                let on = button.contains_pointer();
                on_saves = on_saves.or(ExportFocus {
                    png: on,
                    movie: on && kind == ExportKind::Movie,
                });
                if command_hover(button, command, &hover, &refusal_text(&readiness)).clicked() {
                    self.run(command, &ctx, frame);
                }
            }
            for (command, kind, text, about) in [
                (
                    Command::SaveCsv,
                    ExportKind::Csv,
                    "Save numbers…",
                    "A CSV of every number of every fit, with a header saying how they were made",
                ),
                (
                    Command::SaveStl,
                    ExportKind::Stl,
                    "Save meshes…",
                    &stl_about,
                ),
            ] {
                let readiness = self.exports.readiness(kind, &state);
                let button = ui.add_enabled(readiness.is_ok(), egui::Button::new(text));
                if command_hover(button, command, about, &refusal_text(&readiness)).clicked() {
                    self.run(command, &ctx, frame);
                }
            }
            on_saves
        });
        demo::mark(&saves.response, demo::Target::Saves);
        let saving: Vec<&str> = [
            (ExportKind::Png, "3D view"),
            (ExportKind::Figure, "figure panel"),
            (ExportKind::Movie, "movie"),
            (ExportKind::Csv, "numbers"),
            (ExportKind::Stl, "meshes"),
        ]
        .into_iter()
        .filter(|(kind, _)| self.exports.is_busy(*kind))
        .map(|(_, what)| what)
        .collect();
        if self.movie_due.is_some() {
            spinner_with(ui, "Drawing the movie");
        } else if !saving.is_empty() {
            spinner_with(ui, &format!("Saving {}", saving.join(", ")));
        }
        match &self.exports.status {
            Some(Outcome::Saved { message, folder }) => {
                ui.label(message);
                if ui.small_button("Show in folder").clicked() {
                    export::show_folder(folder);
                }
            }
            Some(Outcome::Failed(error)) => error_label(ui, error),
            Some(Outcome::Cancelled) | None => {}
        }
        saves.inner.or(ExportFocus {
            png: on_summary,
            movie: false,
        })
    }

    fn png_size_controls(&mut self, ui: &mut egui::Ui, max_side: u32) -> bool {
        let size_row = ui.horizontal(|ui| {
            ui.label("PNG size");
            let menu = egui::ComboBox::from_id_salt("png_size")
                .selected_text(self.look.export_size.label())
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.look.export_size,
                        ExportSize::MatchView,
                        "Match view",
                    )
                    .on_hover_text(
                        "Twice the 3D view's size on screen: the PNG follows the window",
                    );
                    for preset in export::PNG_PRESETS {
                        let [w, h] = preset.size().get();
                        ui.selectable_value(
                            &mut self.look.export_size,
                            ExportSize::Preset(preset),
                            format!("{} · {w} × {h}", preset.name()),
                        );
                    }
                    let custom = matches!(self.look.export_size, ExportSize::Custom(_));
                    if ui
                        .selectable_label(custom, "Custom")
                        .on_hover_text("Type a width and a height, starting from the size now")
                        .clicked()
                    {
                        let size = self.look.export_size.fixed().unwrap_or_else(|| {
                            let png = self.look.export_size.resolve(self.view_px, max_side);
                            PngSize::nearest(png.unwrap_or([2400, 1800]))
                        });
                        self.look.export_size = ExportSize::Custom(size);
                    }
                });
            menu.inner.is_some()
        });
        size_row
            .response
            .on_hover_text("Pixel size of the 3D view PNG; the figure panel is built around it");
        if let ExportSize::Custom(size) = self.look.export_size {
            let [mut w, mut h] = size.get();
            let changed = ui
                .horizontal(|ui| {
                    let side = |value| {
                        egui::DragValue::new(value)
                            .range(export::PNG_SIDES)
                            .speed(10)
                            .suffix(" px")
                    };
                    let width = stable_ids(ui, "png_width", |ui| ui.add(side(&mut w)));
                    ui.label("×");
                    let height = stable_ids(ui, "png_height", |ui| ui.add(side(&mut h)));
                    width.on_hover_text("Width").changed()
                        | height.on_hover_text("Height").changed()
                })
                .inner;
            if changed {
                self.look.export_size = ExportSize::Custom(PngSize::nearest([w, h]));
            }
        }
        let requested = self.look.export_size.requested(self.view_px);
        let png = self.look.export_size.resolve(self.view_px, max_side);
        if let (Some([rw, rh]), Some([w, h])) = (requested, png) {
            if [rw, rh] != [w, h] {
                warning_label(
                    ui,
                    format!(
                        "{rw} × {rh} px is more than this graphics card renders at once \
                         ({max_side} px a side, {:.1} megapixels); the PNGs will be \
                         {w} × {h} px.",
                        export::MAX_EXPORT_PIXELS as f64 / 1e6
                    ),
                );
            }
        }
        let follows = if self.look.export_size == ExportSize::MatchView {
            "Follows the window. Now "
        } else {
            ""
        };
        match png {
            Some([w, h]) => {
                let [fw, fh] = export::figure_layout([w, h]).canvas;
                ui.small(format!(
                    "{follows}3D view {w} × {h} px, figure panel {fw} × {fh} px."
                ));
                if self.look.export_size.labels_crowd([w, h]) {
                    warning_label(
                        ui,
                        "At this size the labels keep a legible size, so the colour bar or \
                         key and the caption may cover the surfaces. Point here to see.",
                    );
                }
            }
            None => {
                ui.small("Follows the window.");
            }
        }
        if self.look.export_size != ExportSize::MatchView {
            ui.small(
                "With the pointer here or on a PNG's Save button, the 3D view frames what the \
                 PNGs show; the dimmed edges are left out.",
            );
        }
        size_row.inner
    }

    fn view_panel(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame, focus: ExportFocus) {
        let whole = ui.max_rect();
        if self.chain.object(Role::Wt).is_none() {
            let rect = whole;
            match self.empty_view(ui, rect) {
                Some(StartChoice::ReopenLast) => {
                    if let Some(last) = self.recent.first().cloned() {
                        self.open_recent(&last);
                    }
                }
                Some(StartChoice::Example) => self.open_example(),
                Some(StartChoice::Method) => self.show_method = true,
                Some(StartChoice::Manual) => self.show_manual = true,
                Some(StartChoice::Demo) => self.start_demo(&ui.ctx().clone()),
                None => {}
            }
            return;
        }
        let bar_bottom = self.view_bar(ui, whole, frame);
        let rect = egui::Rect::from_min_max(egui::pos2(whole.left(), bar_bottom), whole.max);
        self.view_size = rect.size().into();
        self.frame_new_objects();
        self.follow_view_size();
        let max_side = max_png_side(frame.wgpu_render_state());
        let movie = self.movie_preview(focus);
        let seen = movie.unwrap_or(self.camera);
        let framing = Framing::new(self.look.export_size, seen, rect, max_side);
        let preview = self.export_preview(focus);
        let (scale, png_annotation_scale) = (framing.line_scale, framing.annotation_scale);
        let (picture, annotation_scale) = match framing.frame.filter(|_| preview) {
            Some(frame) => (frame, png_annotation_scale),
            None => (rect, 1.0),
        };
        let in_picture = ui.painter().with_clip_rect(picture);
        // The view is laid out after the panels, so where it overlaps their edges its drag would
        // win over theirs; it leaves them the strip they resize from.
        let drag_area = rect.shrink2(egui::vec2(PANEL_GRAB_RADIUS, 0.0));
        // Drag only: a view that also took clicks would wait until the pointer had moved a few
        // pixels to tell a drag from a click, and drop those pixels, so small turns did nothing.
        let response = ui.allocate_rect(drag_area, egui::Sense::drag());
        let drag = response.drag_delta();
        if response.dragged_by(egui::PointerButton::Primary) {
            self.camera.orbit(drag.x, drag.y);
        } else if response.dragged_by(egui::PointerButton::Secondary)
            || response.dragged_by(egui::PointerButton::Middle)
        {
            self.camera
                .pan(drag.x, drag.y, picture.width().min(picture.height()));
        }
        if response.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                match response.hover_pos() {
                    Some(at) => {
                        let off = at - picture.center();
                        let short = picture.width().min(picture.height());
                        self.camera.zoom_at(scroll, off.x, off.y, short);
                    }
                    None => self.camera.zoom(scroll),
                }
            }
        }

        let ppp = ui.ctx().pixels_per_point();
        let scene_ppp = ppp * scale;
        let origin_px = ((picture.min - rect.min) * ppp).into();
        let shown = self
            .shown()
            .frame(scene_ppp, origin_px, &self.units, &self.names);
        if let Some(rs) = frame.wgpu_render_state() {
            self.sync_gpu(rs);
            let size_px = [to_px(rect.width() * ppp), to_px(rect.height() * ppp)];
            self.view_px = size_px;
            self.view_ppp = ppp;
            let texture = self
                .scene
                .paint(rs, size_px, &framing.camera, scene_ppp, &shown);
            if let Some(id) = texture {
                let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                ui.painter().image(id, rect, uv, egui::Color32::WHITE);
            }
        }
        if let Some(frame) = framing.frame.filter(|_| preview) {
            let note = if movie.is_some() {
                MOVIE_VIEWFINDER_NOTE
            } else {
                VIEWFINDER_NOTE
            };
            paint_viewfinder(ui.painter(), rect, frame, note);
        }
        let compact_legend = export::legend_is_compact(picture.width() / annotation_scale);
        if let Some(bar) = &shown.bar {
            let height = colormap::bar_height(picture.height(), annotation_scale);
            colormap::paint_color_bar(
                &in_picture,
                picture.left_top() + egui::vec2(12.0, 12.0) * annotation_scale,
                bar,
                height,
                annotation_scale,
                !compact_legend,
            );
        }
        if !preview || self.look.export_markers {
            let scale = if preview { annotation_scale } else { 1.0 };
            self.paint_spots(&in_picture, rect, &framing.camera, scale);
        }
        let per_unit = framing
            .camera
            .pixels_per_unit([rect.width(), rect.height()]);
        let scale_bar = (!preview || self.look.export_scale_bar).then(|| {
            export::scale_bar(
                per_unit,
                picture.width() / annotation_scale,
                annotation_scale,
                &self.units,
            )
        });
        if let Some(bar) = scale_bar.flatten() {
            paint_scale_bar(&in_picture, picture, &bar, annotation_scale);
        }
        let notice = self.nested_notice();
        if let Some(key) = shown.key.as_ref().filter(|_| notice.is_none()) {
            colormap::paint_swatch_key(
                &in_picture,
                picture.left_top() + egui::vec2(12.0, 12.0) * annotation_scale,
                key,
                annotation_scale,
                picture.width() - 24.0 * annotation_scale,
            );
        }

        if let Some(notice) = notice {
            notice.paint(
                ui.painter(),
                picture.left_top() + egui::vec2(12.0, 12.0),
                egui::Align2::LEFT_TOP,
                15.0,
                (picture.width() - 24.0).max(120.0),
            );
        }

        let label = if self.chain.results().active_fit.is_some() {
            self.caption()
        } else if self.chain.object(Role::Ko).is_some()
            && self.chain.busy().contains(&JobKind::Align)
        {
            Some(format!("Aligning {}…", self.names.of(Role::Ko)))
        } else {
            None
        };
        let caption = label.map(|label| {
            let lines = export::caption_lines(&label, picture.width() / annotation_scale);
            in_picture.text(
                picture.left_bottom() + CAPTION_INSET * annotation_scale,
                egui::Align2::LEFT_BOTTOM,
                lines.join("\n"),
                theme::figure_font(ui.ctx(), 15.0 * annotation_scale),
                VIEW_TEXT,
            )
        });
        let legend_note = shown
            .bar
            .as_ref()
            .filter(|_| compact_legend)
            .and_then(|bar| bar.note.clone());
        if let Some(note) = legend_note {
            let lines = export::foot_note_lines(&note, picture.width() / annotation_scale);
            let bottom =
                caption.map_or(picture.bottom() + CAPTION_INSET.y * annotation_scale, |c| {
                    c.top()
                }) - export::FOOT_NOTE_GAP_PT * annotation_scale;
            in_picture.text(
                egui::pos2(picture.left() + CAPTION_INSET.x * annotation_scale, bottom),
                egui::Align2::LEFT_BOTTOM,
                lines.join("\n"),
                theme::figure_font(ui.ctx(), export::FOOT_NOTE_PT * annotation_scale),
                VIEW_TEXT,
            );
        }
        let mut note_inset = 10.0;
        if self.look.show_gizmo {
            let gizmo = self.orientation();
            let corner = glam::Vec2::new(picture.right(), picture.bottom());
            let centre = orientation::gizmo_centre(corner, annotation_scale);
            paint_orientation(&in_picture, &gizmo.marks(centre, annotation_scale));
            if let Some(legend) = gizmo.labels.legend {
                let area = egui::Rect::from_center_size(
                    egui::pos2(centre.x, centre.y),
                    egui::Vec2::splat(orientation::GIZMO_SIZE_PT * annotation_scale),
                );
                let id = ui.make_persistent_id("orientation_gizmo");
                ui.interact(area, id, egui::Sense::hover())
                    .on_hover_text(legend);
            }
            note_inset = (orientation::GIZMO_MARGIN_PT + orientation::GIZMO_SIZE_PT)
                * annotation_scale
                + 8.0;
        }
        if let Some(note) = self.stale_note() {
            let bottom = match caption {
                Some(c) if c.right() > picture.center().x => c.top() - 4.0,
                _ => picture.bottom() - 10.0,
            };
            note.paint(
                ui.painter(),
                egui::pos2(picture.right() - note_inset, bottom),
                egui::Align2::RIGHT_BOTTOM,
                13.0,
                (0.5 * picture.width() - note_inset).max(160.0),
            );
        }
    }

    fn empty_view(&self, ui: &mut egui::Ui, rect: egui::Rect) -> Option<StartChoice> {
        let opening: Vec<&Path> = [Role::Wt, Role::Ko]
            .into_iter()
            .filter_map(|role| self.chain.opening_file(role))
            .collect();
        if !opening.is_empty() {
            opening_note(ui, rect, &opening);
            None
        } else if let Some(ko) = self.chain.object(Role::Ko) {
            let names = &self.names;
            let keys = shortcut_keys(ui.ctx(), Command::Open(Role::Wt));
            let mut open = format!(
                "Use Open… under {} on the left, or {keys}",
                names.of(Role::Wt)
            );
            if self.drop_supported {
                open.push_str(", or drag the file onto this window");
            }
            let ko = recent::with_folder(&ko.path);
            let heading = format!("Open {}", names.of(Role::Wt));
            let text = names.fill(&format!(
                "{{2}} is {ko}; it is aligned onto {{1}} once {{1}} is open. {open}."
            ));
            centred_paragraphs(
                ui,
                rect,
                vec![
                    vec![egui::RichText::new(heading).heading()],
                    vec![egui::RichText::new(text)],
                ],
            );
            None
        } else {
            self.first_steps(ui, rect)
        }
    }

    fn first_steps(&self, ui: &mut egui::Ui, rect: egui::Rect) -> Option<StartChoice> {
        let ctx = ui.ctx().clone();
        let keys = |command| shortcut_keys(&ctx, command);
        let names = &self.names;
        let mut open = names.fill(&format!(
            "Open… under {{1}} and under {{2}} on the left, or {} for {{1}} and {} for {{2}}",
            keys(Command::Open(Role::Wt)),
            keys(Command::Open(Role::Ko))
        ));
        if self.drop_supported {
            open.push_str(", or drag the files onto this window");
        }
        let paragraphs = [
            (
                "Formats",
                "STL or OBJ surface meshes, from any segmentation software. An OBJ from Pleiad \
                 keeps its atlas directions when its scene.json is in the same folder."
                    .to_string(),
            ),
            ("To open", format!("{open}.")),
            (
                "Then",
                names.fill(
                    "{2} is aligned onto {1}, rigid by default so a size difference stays \
                     visible. The numbers and the other views follow. Click a surface's name on \
                     the left to rename it.",
                ),
            ),
        ];
        let last = self
            .recent
            .first()
            .map(|pair| (("Last pair", format!("{}.", pair.label())), pair.paths()));
        let heading = egui::RichText::new("Open two surfaces").heading();
        let led = paragraphs
            .into_iter()
            .chain(last.as_ref().map(|(p, _)| p.clone()))
            .map(|(lead, text)| {
                vec![
                    egui::RichText::new(format!("{lead}  ")).strong(),
                    egui::RichText::new(text),
                ]
            });
        let mut opening: Vec<(&str, String, StartChoice)> = last
            .map(|(_, paths)| ("Reopen last pair", paths, StartChoice::ReopenLast))
            .into_iter()
            .collect();
        opening.push((
            "Try the example",
            EXAMPLE_HOVER.to_string(),
            StartChoice::Example,
        ));
        let reading = vec![
            (DEMO_TITLE, DEMO_HOVER.to_string(), StartChoice::Demo),
            (manual::TITLE, MANUAL_HOVER.to_string(), StartChoice::Manual),
            (METHOD_TITLE, METHOD_HOVER.to_string(), StartChoice::Method),
        ];
        let rows = [opening, reading];
        let labels = rows
            .iter()
            .map(|row| row.iter().map(|(l, h, _)| (*l, h.clone())).collect())
            .collect();
        let clicked = centred_block(
            ui,
            rect,
            std::iter::once(vec![heading]).chain(led).collect(),
            labels,
        );
        clicked.map(|i| rows.concat()[i].2)
    }

    fn export_preview(&self, focus: ExportFocus) -> bool {
        self.show_frame || focus.png || self.exports.any_busy()
    }

    fn movie_preview(&self, focus: ExportFocus) -> Option<OrbitCamera> {
        if !(focus.movie || self.movie_due.is_some() || self.exports.is_busy(ExportKind::Movie)) {
            return None;
        }
        let (lo, hi) = self.scene_bounds()?;
        let mut camera = self.camera;
        camera.fit_bounds(lo, hi);
        Some(camera)
    }

    fn view_bar(&mut self, ui: &mut egui::Ui, whole: egui::Rect, frame: &eframe::Frame) -> f32 {
        let ctx = ui.ctx().clone();
        let inset = VIEW_BUTTONS_INSET;
        let width = whole.width() - 2.0 * inset;
        let gap = ui.spacing().item_spacing.x;
        let mut right = Vec::new();
        if !self.show_numbers {
            right.push("Show numbers");
        }
        right.extend(["Help", "Frame", "Camera"]);
        if !self.show_controls {
            right.push("Show controls");
        }
        let right_width = buttons_width(ui, &right, gap);
        let views_width = view_switch_width(ui);
        let fits_width = buttons_width(ui, &FitKind::ALL.map(FitKind::label), VIEW_SWITCH_GAP);
        let fits_first = views_width + BAR_GROUP_GAP + fits_width <= width;
        let first_used = views_width
            + if fits_first {
                BAR_GROUP_GAP + fits_width
            } else {
                0.0
            };
        let right_row = if first_used + BAR_GROUP_GAP + right_width <= width {
            0
        } else if fits_first || fits_width + BAR_GROUP_GAP + right_width <= width {
            1
        } else {
            2
        };
        let row_step = ui.spacing().interact_size.y + inset;
        let area = |row: usize, left: f32, layout: egui::Layout| {
            let top = whole.top() + inset + row as f32 * row_step;
            egui::UiBuilder::new()
                .max_rect(egui::Rect::from_min_max(
                    egui::pos2(left, top),
                    whole.right_bottom() - egui::vec2(inset, inset),
                ))
                .layout(layout)
        };
        let left = whole.left() + inset;
        let ltr = egui::Layout::left_to_right(egui::Align::Min);
        let mut views = ui.new_child(area(0, left, ltr));
        segmented(&mut views, |ui| self.view_switch(ui, frame));
        let fits_at = if fits_first {
            area(0, views.min_rect().right() + BAR_GROUP_GAP, ltr)
        } else {
            area(1, left, ltr)
        };
        let mut fits = ui.new_child(fits_at);
        segmented(&mut fits, |ui| self.fit_switch(ui, frame));
        let rtl = egui::Layout::right_to_left(egui::Align::Min);
        let mut bar = ui.new_child(area(right_row, left, rtl));
        if !self.show_numbers {
            let show = bar.button("Show numbers");
            if command_hover(
                show,
                Command::ToggleNumbers,
                "The Numbers panel on the right",
                "",
            )
            .clicked()
            {
                self.run(Command::ToggleNumbers, &ctx, frame);
            }
        }
        self.help_menu(&mut bar);
        self.frame_toggle(&mut bar, frame);
        self.camera_menu(&mut bar, frame);
        if !self.show_controls {
            let show = bar.button("Show controls");
            if command_hover(
                show,
                Command::ToggleControls,
                "The controls on the left",
                "",
            )
            .clicked()
            {
                self.run(Command::ToggleControls, &ctx, frame);
            }
        }
        [views, fits, bar]
            .iter()
            .map(|u| u.min_rect().bottom())
            .fold(whole.top(), f32::max)
            + inset
    }

    fn fit_switch(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        ui.spacing_mut().item_spacing.x = VIEW_SWITCH_GAP;
        let ctx = ui.ctx().clone();
        let active = self.chain.active();
        for kind in FitKind::ALL {
            let fit = Command::Fit(kind);
            let button = segment(ui, self.can_run(fit, frame), active == kind, kind.label());
            let scale = self
                .chain
                .results()
                .fits
                .filter(|_| kind == FitKind::Scaled)
                .map_or_else(String::new, |fits| {
                    format!(", {}", notation::scale_factor(fits[kind].pose.scale))
                });
            let about = format!(
                "Show the {} fit{scale}: the 3D view, its caption and the PNGs follow",
                kind.label()
            );
            let blocked = match self.chain.fit_unavailable(kind) {
                Some(reason) => format!("Not available: {reason}"),
                None => "Waiting for the alignment".to_string(),
            };
            let button = command_hover(button, fit, &about, &blocked)
                .on_hover_text(self.names.fill(fit_note(kind)));
            if button.clicked() {
                self.run(fit, &ctx, frame);
            }
        }
    }

    fn camera_menu(&mut self, bar: &mut egui::Ui, frame: &eframe::Frame) {
        let ctx = bar.ctx().clone();
        let menu = bar.menu_button("Camera", |ui| {
            let reset = ui.button("Reset view");
            if command_hover(reset, Command::ResetView, "", "").clicked() {
                self.run(Command::ResetView, &ctx, frame);
                ui.close();
            }
            if ui
                .button("Fit to view")
                .on_hover_text(
                    "Frames the surfaces from where the camera looks now. Reset view also turns \
                     the camera back.",
                )
                .clicked()
            {
                self.fit_camera();
                ui.close();
            }
            ui.separator();
            for axis in Axis::ALL {
                let item = ui.button(format!("View from {}", axis.label()));
                demo::mark(&item, demo::Target::ViewFrom(axis));
                if item.clicked() {
                    self.view_from(axis);
                    ui.close();
                }
            }
        });
        demo::mark(&menu.response, demo::Target::CameraMenu);
        menu.response
            .on_hover_text("Reset the view, or look from an axis");
    }

    fn frame_toggle(&mut self, bar: &mut egui::Ui, frame: &eframe::Frame) {
        let toggle = Command::ToggleFrame;
        let button = egui::Button::selectable(self.show_frame, "Frame").frame_when_inactive(true);
        let button = bar.add_enabled(self.can_run(toggle, frame), button);
        let about = "Keep the PNGs' frame in the 3D view while you turn it; what the dimmed \
                     edges show is left out of the PNGs";
        let blocked = "The PNGs take the 3D view's own shape (PNG size: Match view), so there is \
                       no frame";
        if command_hover(button, toggle, about, blocked).clicked() {
            self.run(toggle, &bar.ctx().clone(), frame);
        }
    }

    fn help_menu(&mut self, bar: &mut egui::Ui) {
        bar.menu_button("Help", |ui| {
            let manual = command_hover(
                ui.button(format!("{}…", manual::TITLE)),
                Command::ToggleManual,
                MANUAL_HOVER,
                "",
            );
            if manual.clicked() {
                self.show_manual = true;
                ui.close();
            }
            if ui
                .button(format!("{DEMO_TITLE}…"))
                .on_hover_text(DEMO_HOVER)
                .clicked()
            {
                self.start_demo(&ui.ctx().clone());
                ui.close();
            }
            if ui
                .button(format!("{METHOD_TITLE}…"))
                .on_hover_text(METHOD_HOVER)
                .clicked()
            {
                self.show_method = true;
                ui.close();
            }
            ui.separator();
            let above = ui.min_rect().height() + HELP_MENU_MARGIN;
            let room = (ui.ctx().content_rect().height() - above).max(HELP_MENU_MIN_LIST);
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            egui::ScrollArea::vertical()
                .max_height(room)
                .min_scrolled_height(room)
                .show(ui, |ui| {
                    ui.label(egui::RichText::new("Mouse, in the 3D view").strong());
                    key_grid(
                        ui,
                        "mouse_list",
                        MOUSE.iter().map(|&(k, v)| (k.to_string(), v.to_string())),
                    );
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new("Keys").strong());
                    self.key_list(ui);
                });
        });
    }

    fn has_frame(&self) -> bool {
        self.started() && self.look.export_size.fixed().is_some()
    }

    fn view_switch(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        ui.spacing_mut().item_spacing.x = VIEW_SWITCH_GAP;
        let ctx = ui.ctx().clone();
        for mode in ViewMode::ALL {
            let show = Command::Show(mode);
            let button = segment(
                ui,
                self.can_run(show, frame),
                self.look.view == mode,
                mode.label(),
            );
            if command_hover(button, show, "", mode.unavailable_reason()).clicked() {
                self.run(show, &ctx, frame);
            }
        }
    }

    fn started(&self) -> bool {
        [Role::Wt, Role::Ko].into_iter().any(|role| {
            self.chain.object(role).is_some() || self.chain.opening_file(role).is_some()
        })
    }

    fn manual_panel(&mut self, ui: &mut egui::Ui, width: egui::Rangef, numbers_aside: bool) {
        let title = theme::bold_font(ui.ctx(), theme::SIZE_TITLE);
        let close_hover = shortcut_text(ui.ctx(), Command::ToggleManual);
        let mut close = false;
        egui::Panel::right("manual_panel")
            .default_size(manual::DEFAULT_WIDTH)
            .size_range(width)
            .show_animated_inside(ui, self.show_manual, |ui| {
                let mut jump = None;
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(manual::TITLE).font(title));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        close = ui.button("Close").on_hover_text(close_hover).clicked();
                        egui::ComboBox::from_id_salt("manual_contents")
                            .selected_text("Contents")
                            .height(MANUAL_CONTENTS_HEIGHT)
                            .show_ui(ui, |ui| {
                                for (section, heading) in manual::headings().enumerate() {
                                    if ui.selectable_label(false, heading).clicked() {
                                        jump = Some(section);
                                    }
                                }
                            })
                            .response
                            .on_hover_text("Go to one of the manual's sections");
                    });
                });
                if numbers_aside {
                    ui.label(
                        egui::RichText::new(MANUAL_NUMBERS_ASIDE)
                            .small()
                            .color(theme::TEXT_WEAK),
                    );
                }
                ui.separator();
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| manual::show(ui, jump));
            });
        if close {
            self.show_manual = false;
        }
    }

    fn method_window(&mut self, ctx: &egui::Context) {
        if !self.show_method {
            return;
        }
        let height = (ctx.content_rect().height() - 2.0 * METHOD_MARGIN).max(160.0);
        let heading = theme::bold_font(ctx, theme::SIZE_TITLE);
        let lead = theme::bold_font(ctx, theme::SIZE_BODY);
        let modal = dialog(ctx, "method_window")
            .backdrop_color(egui::Color32::from_black_alpha(METHOD_BACKDROP_ALPHA))
            .show(ctx, |ui| {
                ui.set_width(METHOD_WIDTH);
                let close = ui
                    .horizontal(|ui| {
                        ui.label(egui::RichText::new(METHOD_TITLE).font(heading.clone()));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.button("Close").clicked()
                        })
                        .inner
                    })
                    .inner;
                ui.separator();
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                egui::ScrollArea::vertical()
                    .max_height(height - METHOD_HEAD_HEIGHT)
                    .show(ui, |ui| {
                        for (title, text) in method_paragraphs(&self.names) {
                            ui.add_space(METHOD_PARAGRAPH_GAP);
                            ui.label(egui::RichText::new(title).font(lead.clone()));
                            ui.label(text);
                        }
                    });
                close
            });
        if modal.inner || modal.should_close() {
            self.show_method = false;
        }
    }

    fn key_list(&self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let rows = KEY_LIST_ORDER
            .iter()
            .map(|&command| (shortcut_keys(&ctx, command), command.describe(&self.names)))
            .chain(camera_key_rows(&ctx));
        key_grid(ui, "key_list", rows);
    }

    fn nested_notice(&self) -> Option<Status> {
        if self.look.view != ViewMode::Nested {
            return None;
        }
        if self.no_overlap() {
            return Some(Status::Warning("No overlap at this alignment".to_string()));
        }
        if let Some(err) = self.chain.results().nested_error {
            return Some(Status::Error(err.to_string()));
        }
        (self.chain.results().nested.is_none() && self.chain.busy().contains(&JobKind::Nested))
            .then(|| Status::Progress(format!("{}…", JobKind::Nested.label())))
    }

    fn numbers_panel(&mut self, ui: &mut egui::Ui) {
        if heading_with_hide(ui, "Numbers", true, Command::ToggleNumbers) {
            self.show_numbers = false;
        }
        let busy = self.chain.busy();
        for kind in [JobKind::Align, JobKind::Compare, JobKind::Nested] {
            if busy.contains(&kind) {
                spinner_with(ui, kind.label());
            }
        }
        if let Some(err) = self.chain.results().compare_error {
            error_label(ui, err);
        }
        let Some(comparisons) = self.chain.results().comparisons.cloned() else {
            let loading = busy.contains(&JobKind::LoadWt) || busy.contains(&JobKind::LoadKo);
            if loading {
                ui.label("Waiting for both surfaces.");
            } else if busy.is_empty() && self.chain.results().compare_error.is_none() {
                ui.label("Open both surfaces to compare them.");
            }
            return;
        };
        ui.add_enabled_ui(!self.numbers_stale(), |ui| {
            if let Some(kind) = self.numbers_grids(ui, &comparisons) {
                self.chain.select_fit(kind);
            }
            self.largest_differences(ui, &comparisons);
            self.objects_grid(ui, &comparisons);
        });
    }

    fn current_spots(&mut self, c: &Arc<Comparisons>) -> Option<&SpotList> {
        let role = self.look.distance.show;
        let fit = self.chain.active();
        let fresh = self
            .spots
            .as_ref()
            .is_some_and(|l| l.comparisons.is_current(c) && l.fit == fit && l.role == role);
        if !fresh {
            self.spots = SpotList::new(
                c,
                fit,
                role,
                self.chain.object(Role::Wt)?,
                self.chain.object(Role::Ko)?,
            );
            self.marked_spot = None;
        }
        self.spots.as_ref()
    }

    fn largest_differences(&mut self, ui: &mut egui::Ui, c: &Arc<Comparisons>) {
        subheading(ui, "Largest differences");
        let role = self.look.distance.show;
        ui.label(format!(
            "On {}, as the Distance view shows it.",
            self.names.of(role)
        ))
        .on_hover_text("Show on, under Look in the Distance view, changes the surface measured");
        let units = self.units.clone();
        let length = |v: f32| {
            notation::quantity(Some(f64::from(v.abs())), Measure::new(Unit::Length, &units))
        };
        let other = self.names.of(role.other()).to_string();
        let fit = self.chain.active();
        let beyond_now = self.share_beyond.or(c.key.voxel);
        let Some(list) = self.current_spots(c) else {
            return;
        };
        let rows: Vec<(String, f32)> = list
            .spots
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let side = if s.spot.distance >= 0.0 {
                    "outside"
                } else {
                    "inside"
                };
                (
                    format!("{}  {} {side} {other}", i + 1, length(s.spot.distance)),
                    s.spot.distance,
                )
            })
            .collect();
        let share = list.share(beyond_now);
        let mut clicked = None;
        ui.horizontal_wrapped(|ui| {
            for (i, (text, _)) in rows.iter().enumerate() {
                let marked = self.marked_spot == Some(i);
                let hover = format!(
                    "{} there lies {}. Click to turn the view to it.",
                    self.names.of(role),
                    text.split_once("  ").map_or("", |(_, rest)| rest),
                );
                let row = ui.selectable_label(marked, ranked(ui, text, marked));
                demo::mark(&row, demo::Target::Largest(i));
                if row.on_hover_text(hover).clicked() {
                    clicked = Some(i);
                }
            }
        });
        ui.small(format!(
            "The farthest points of {} from {other} under the {} fit, one per region. Click a \
             row to turn the view to it.",
            self.names.of(role),
            fit.label()
        ));
        if let Some(i) = clicked {
            self.show_spot(i);
        }
        let mut beyond = self.share_beyond.or(c.key.voxel);
        ui.horizontal_wrapped(|ui| {
            ui.label("Farther apart than");
            let drag = egui::DragValue::new(&mut beyond)
                .range(0.0..=f32::MAX)
                .speed(f64::from(c.key.voxel) * 0.05)
                .max_decimals(2)
                .suffix(format!(" {units}"));
            if ui
                .add(drag)
                .on_hover_text("The comparison's voxel size until you set another")
                .changed()
            {
                self.share_beyond = AutoOr::Set(beyond);
            }
            let text = match share {
                Some(f) => format!("{} of {}", notation::percent(f), self.names.of(role)),
                None => notation::MISSING.to_string(),
            };
            ui.label(text).on_hover_text(
                "The share of the surface's area lying farther from the other surface than \
                 this, inside or outside",
            );
        });
        if self.share_beyond.is_set() && ui.small_button("Automatic distance").clicked() {
            self.share_beyond = AutoOr::Auto;
        }
    }

    fn shown_spots(&self) -> Option<&SpotList> {
        if self.look.view != ViewMode::Distance {
            return None;
        }
        let list = self.spots.as_ref()?;
        let current = self
            .chain
            .results()
            .comparisons
            .is_some_and(|c| list.comparisons.is_current(c));
        (current && list.fit == self.chain.active() && list.role == self.look.distance.show)
            .then_some(list)
    }

    fn export_markers(&self) -> Vec<export::Marker> {
        let Some(list) = self.shown_spots().filter(|_| self.look.export_markers) else {
            return Vec::new();
        };
        (0..list.spots.len())
            .map(|i| self.marker(list, i))
            .collect()
    }

    fn paint_spots(
        &self,
        painter: &egui::Painter,
        rect: egui::Rect,
        camera: &OrbitCamera,
        scale: f32,
    ) {
        let Some(list) = self.shown_spots() else {
            return;
        };
        let markers: Vec<_> = (0..list.spots.len())
            .map(|i| self.marker(list, i))
            .collect();
        let font = egui::FontId::proportional(export::MARKER_NUMBER_PT * scale);
        let size = [rect.width(), rect.height()];
        for m in export::place_markers(&markers, camera, size, scale) {
            let at = rect.min + egui::vec2(m.at[0], m.at[1]);
            let r = export::marker_radius_pt(m.marked) * scale;
            let opacity = if m.behind {
                export::BEHIND_OPACITY
            } else {
                1.0
            };
            let black = egui::Color32::BLACK.gamma_multiply(opacity);
            let white = egui::Color32::WHITE.gamma_multiply(opacity);
            let stroke = |width: f32, color| egui::Stroke::new(width * scale, color);
            painter.circle_stroke(at, r + scale, stroke(3.0, black));
            painter.circle_stroke(at, r, stroke(2.0, white));
            let label = rect.min + egui::Vec2::from(m.label_bottom_left);
            let number = m.number.to_string();
            for d in [[-1.0, 0.0], [1.0, 0.0], [0.0, -1.0], [0.0, 1.0]] {
                painter.text(
                    label + egui::vec2(d[0], d[1]) * scale,
                    egui::Align2::LEFT_BOTTOM,
                    &number,
                    font.clone(),
                    black,
                );
            }
            painter.text(
                label,
                egui::Align2::LEFT_BOTTOM,
                number,
                font.clone(),
                white,
            );
        }
    }

    fn marker(&self, list: &SpotList, i: usize) -> export::Marker {
        let spot = &list.spots[i];
        export::Marker {
            position: spot.position,
            outward: spot.outward,
            number: i + 1,
            marked: self.marked_spot == Some(i),
        }
    }

    fn show_spot(&mut self, i: usize) {
        let Some(spot) = self.spots.as_ref().and_then(|l| l.spots.get(i)) else {
            return;
        };
        self.look.view = ViewMode::Distance;
        self.camera.face_point(spot.position, spot.outward);
        self.marked_spot = Some(i);
    }

    fn numbers_grids(&self, ui: &mut egui::Ui, c: &Comparisons) -> Option<FitKind> {
        let summary = summary::sentences(&c.rows, self.chain.active(), &self.names, &self.units);
        if !summary.is_empty() {
            let text = ui.label(summary.join(" "));
            demo::mark(&text, demo::Target::Summary);
            text.on_hover_text(summary::NOTE);
        }
        subheading(ui, "Comparison");
        let (table, clicked) = self.fit_table(ui, |k| c.key.nudged[k]);
        let mut table = table.one_line();
        for ((label, note), row) in c
            .rows
            .iter()
            .filter_map(|r| comparison_label(r.name).map(|label| (label, r)))
        {
            let name = row_name(&self.names.fill(label), Measure::new(row.unit, &self.units));
            let texts = notation::row(&FitKind::ALL.map(|k| row.values[k]), row.unit);
            table
                .row(ui, name, |ui, k| {
                    let kind = FitKind::ALL[k];
                    let (text, hover) =
                        number_cell(row.values[kind], row.unit, c.unavailable(kind));
                    let response = ui.label(texts[k].clone().unwrap_or(text));
                    if let Some(hover) = hover {
                        response.on_hover_text(hover);
                    }
                })
                .on_hover_text(self.names.fill(note));
        }
        ui.small(overlap_note(c.key.voxel, &self.units));
        clicked
    }

    fn objects_grid(&self, ui: &mut egui::Ui, c: &Comparisons) {
        subheading(ui, "Objects");
        let (wt_rows, ko_rows) = object_rows(&c.rows);
        let mut table = PanelTable::new(
            ui,
            [Role::Wt, Role::Ko].map(|role| egui::RichText::new(self.names.of(role))),
            None,
        );
        for (w, k) in wt_rows.iter().zip(&ko_rows) {
            let name = table.row(ui, object_label(w.name), |ui, col| {
                let r = [w, k][col];
                ui.label(notation::quantity(
                    fit_independent_value(r),
                    Measure::new(r.unit, &self.units),
                ));
            });
            if w.name == "s1_closed" {
                name.on_hover_text(CLOSED_NOTE);
            }
        }
    }
}

impl eframe::App for CompareApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump();
        self.chain.refresh_grid_check();
        if self.chain.settling() || self.settings_debounce.pending() {
            // Keep frames coming so the debounce timer is polled.
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn on_exit(&mut self) {
        self.flush_settings();
        self.setups.flush();
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        ui.style_mut().interaction.resize_grab_radius_side = PANEL_GRAB_RADIUS;
        if self.chain.region_choices().iter().any(Option::is_some) {
            ui.disable();
        }
        let ctx = ui.ctx().clone();
        self.open_dropped(&ctx);
        match self.movie_due {
            Some(MovieNotice::Announced) => {
                self.movie_due = Some(MovieNotice::Shown);
                ctx.request_repaint();
            }
            Some(MovieNotice::Shown) => {
                self.movie_due = None;
                self.save(ExportKind::Movie, &ctx, frame.wgpu_render_state());
            }
            None => {}
        }
        self.demo_keys(&ctx);
        self.shortcuts(&ctx, frame);
        if let Some(c) = self.chain.results().comparisons.cloned() {
            self.current_spots(&c);
        }
        let window_width = ui.available_width();
        let started = self.started();
        let stored_width = |id: &str, default: f32| {
            egui::containers::panel::PanelState::load(&ctx, egui::Id::new(id))
                .map_or(default, |p| p.rect.width())
        };
        let controls_kept = if self.show_controls || !started {
            stored_width("left_panel", CONTROLS_WIDTH.default)
        } else {
            0.0
        };
        let numbers_kept = stored_width("numbers_panel", NUMBERS_WIDTH.default);
        let numbers_aside = self.show_manual
            && self.show_numbers
            && started
            && window_width - controls_kept - numbers_kept - manual::MIN_WIDTH
                < VIEW_MIN_BESIDE_MANUAL;
        let numbers_shown = self.show_numbers && started && !numbers_aside;
        let numbers_width = if numbers_shown { numbers_kept } else { 0.0 };
        if self.chain.results().file_errors.iter().any(Option::is_some) {
            self.show_controls = true;
        }
        let controls = egui::Panel::left("left_panel")
            .default_size(CONTROLS_WIDTH.default)
            .size_range(CONTROLS_WIDTH.range(window_width, numbers_width))
            .show_animated_inside(ui, self.show_controls || !started, |ui| {
                let on_saves = if started {
                    egui::Panel::bottom("save_buttons")
                        .resizable(false)
                        .frame(
                            egui::Frame::new()
                                .inner_margin(egui::Margin::symmetric(0, SAVE_BUTTONS_MARGIN)),
                        )
                        .show_inside(ui, |ui| self.save_buttons(ui, frame))
                        .inner
                } else {
                    ExportFocus::default()
                };
                let on_export = panel_body(ui, |ui| {
                    self.files_section(ui, frame);
                    if started {
                        section_break(ui);
                        self.view_section(ui);
                        section_break(ui);
                        self.alignment_section(ui);
                        section_break(ui);
                        self.export_section(ui, frame)
                    } else {
                        ExportFocus::default()
                    }
                });
                on_saves.or(on_export)
            });
        let controls_width = controls.as_ref().map_or(0.0, |c| c.response.rect.width());
        let focus = controls.map_or(ExportFocus::default(), |c| c.inner);
        let manual_room = window_width - controls_width - numbers_width - VIEW_MIN_BESIDE_MANUAL;
        let manual_width = egui::Rangef::new(
            manual::MIN_WIDTH,
            manual_room.clamp(manual::MIN_WIDTH, manual::MAX_WIDTH),
        );
        self.manual_panel(ui, manual_width, numbers_aside);
        egui::Panel::right("numbers_panel")
            .default_size(NUMBERS_WIDTH.default)
            .size_range(NUMBERS_WIDTH.range(window_width, controls_width))
            .show_animated_inside(ui, numbers_shown, |ui| {
                panel_body(ui, |ui| self.numbers_panel(ui));
            });
        let view = egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(ui.style())
                    .fill(theme::VIEW_PANEL)
                    .inner_margin(egui::Margin::ZERO),
            )
            .show_inside(ui, |ui| {
                *ui.visuals_mut() = theme::view_visuals();
                self.view_panel(ui, frame, focus)
            })
            .response
            .rect;
        self.region_pickers(&ctx);
        self.folder_window(&ctx);
        self.method_window(&ctx);
        self.drop_hint(&ctx);
        self.example_question(&ctx);
        self.demo_frame(&ctx, frame, view);
    }
}

fn start_pair_sizes_automatic(look: &mut Look) {
    look.sizes.glyph_spacing = AutoOr::Auto;
    look.sizes.max_gap = AutoOr::Auto;
    look.distance.range = Size::Auto;
    look.distance.spacing = Size::Auto;
}

fn view_switch_width(ui: &egui::Ui) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let padding = 2.0 * ui.spacing().button_padding.x;
    let labels: f32 = ViewMode::ALL
        .iter()
        .map(|mode| {
            let galley = ui.painter().layout_no_wrap(
                mode.label().to_string(),
                font.clone(),
                egui::Color32::PLACEHOLDER,
            );
            galley.size().x + padding
        })
        .sum();
    labels + VIEW_SWITCH_GAP * (ViewMode::ALL.len() - 1) as f32
}

const VIEW_SWITCH_GAP: f32 = 2.0;

fn dialog(ctx: &egui::Context, id: &str) -> egui::Modal {
    let frame = egui::Frame::popup(&ctx.global_style())
        .inner_margin(ctx.global_style().spacing.window_margin);
    egui::Modal::new(egui::Id::new(id)).frame(frame)
}

fn segment(ui: &mut egui::Ui, enabled: bool, selected: bool, label: &str) -> egui::Response {
    let response = ui.add_enabled(enabled, egui::Button::selectable(selected, label));
    let pressed = response.has_focus() || response.is_pointer_button_down_on();
    if selected && !pressed {
        let visuals = ui.visuals();
        ui.painter().rect_stroke(
            response.rect,
            visuals.widgets.inactive.corner_radius,
            visuals.selection.stroke,
            egui::StrokeKind::Inside,
        );
    }
    response
}

fn segmented(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let track = ui.painter().add(egui::Shape::Noop);
    add(ui);
    let visuals = ui.visuals();
    ui.painter().set(
        track,
        egui::epaint::RectShape::new(
            ui.min_rect().expand(1.0),
            5.0,
            visuals.widgets.inactive.weak_bg_fill,
            visuals.widgets.noninteractive.bg_stroke,
            egui::StrokeKind::Outside,
        ),
    );
}

fn paint_scale_bar(
    painter: &egui::Painter,
    picture: egui::Rect,
    bar: &export::ScaleBar,
    scale: f32,
) {
    let [margin, line, tick] =
        [12.0, export::SCALE_BAR_LINE_PT, export::SCALE_BAR_TICK_PT].map(|v| v * scale);
    let right = picture.right() - margin;
    let left = right - bar.px;
    let y = picture.top() + margin + 0.5 * tick;
    let stroke = egui::Stroke::new(line, VIEW_TEXT);
    painter.line_segment([egui::pos2(left, y), egui::pos2(right, y)], stroke);
    for x in [left, right] {
        painter.line_segment(
            [egui::pos2(x, y - 0.5 * tick), egui::pos2(x, y + 0.5 * tick)],
            stroke,
        );
    }
    painter.text(
        egui::pos2(right, y + tick),
        egui::Align2::RIGHT_TOP,
        &bar.label,
        theme::figure_font(painter.ctx(), 12.0 * scale),
        VIEW_TEXT,
    );
}

fn paint_orientation(painter: &egui::Painter, marks: &[orientation::Mark]) {
    use orientation::{Mark, LABEL_FILL, LABEL_OUTLINE, LINE_GRAY, OUTLINE_OFFSETS};
    let colour = |[r, g, b]: [u8; 3], alpha| egui::Color32::from_rgba_unmultiplied(r, g, b, alpha);
    let pos = |v: glam::Vec2| egui::pos2(v.x, v.y);
    for mark in marks {
        match *mark {
            Mark::Line {
                from,
                to,
                width,
                alpha,
            } => {
                let stroke = egui::Stroke::new(width, colour(LINE_GRAY, alpha));
                painter.line_segment([pos(from), pos(to)], stroke);
            }
            Mark::Label {
                at,
                text,
                size,
                outline,
                alpha,
            } => {
                let font = theme::figure_font(painter.ctx(), size);
                for (dx, dy) in OUTLINE_OFFSETS {
                    painter.text(
                        pos(at) + egui::vec2(dx, dy) * outline,
                        egui::Align2::CENTER_CENTER,
                        text,
                        font.clone(),
                        colour(LABEL_OUTLINE, alpha),
                    );
                }
                let fill = colour(LABEL_FILL, alpha);
                painter.text(pos(at), egui::Align2::CENTER_CENTER, text, font, fill);
            }
        }
    }
}

fn load_file(path: PathBuf, region: Option<&str>) -> JobOutput {
    let loaded = match read_mesh_file(&path) {
        Ok(loaded) => loaded,
        Err(e) => {
            return JobOutput::Loaded {
                path,
                result: Err(e),
                regions: None,
            }
        }
    };
    let result = match loaded {
        LoadedFile::Stl(mesh) => prepare_mesh(path.clone(), mesh),
        LoadedFile::Obj { regions, scene } if regions.len() > 1 => {
            let sizes = regions
                .iter()
                .map(|r| {
                    let (lo, hi) = r.mesh.bounds().unwrap_or_default();
                    hi - lo
                })
                .collect();
            let wanted = region.and_then(|name| regions.iter().position(|r| r.name == name));
            let choice = RegionChoice {
                path: path.clone(),
                regions: Arc::new(regions),
                sizes: Arc::new(sizes),
                scene,
            };
            let Some(index) = wanted else {
                return JobOutput::PickRegion {
                    path,
                    regions: choice.regions,
                    sizes: choice.sizes,
                    scene: choice.scene,
                };
            };
            let r = choice.regions[index].clone();
            let result = prepare_region(path.clone(), Some(r.name), choice.scene.clone(), r.mesh);
            return JobOutput::Loaded {
                path,
                result: result.map(Arc::new),
                regions: Some(choice),
            };
        }
        LoadedFile::Obj { regions, scene } => match regions.into_iter().next() {
            Some(r) => prepare_region(path.clone(), Some(r.name), scene, r.mesh),
            None => Err(anyhow::anyhow!("{} has no faces", path.display())),
        },
    };
    JobOutput::Loaded {
        path,
        result: result.map(Arc::new),
        regions: None,
    }
}

fn load_role(kind: JobKind) -> Role {
    if kind == JobKind::LoadWt {
        Role::Wt
    } else {
        Role::Ko
    }
}

fn region_picker_title(path: &Path) -> String {
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into(),
    );
    format!("Choose a region — {name}")
}

fn region_row(region: &ObjRegion, size: Vec3, units: &str) -> [String; 3] {
    let extent = size
        .to_array()
        .map(|c| notation::number(f64::from(c), Unit::Length));
    [
        display_name(&region.name),
        format!(
            "{} triangles",
            notation::count(region.mesh.triangles.len() as u64)
        ),
        notation::with_unit(extent.join(" × "), Measure::new(Unit::Length, units)),
    ]
}

pub(crate) fn refine_available(kind: FitKind) -> bool {
    match kind {
        FitKind::Rigid | FitKind::Scaled => true,
        FitKind::AsExported => false,
    }
}

fn is_nudged(nudge: &Nudge) -> bool {
    *nudge != Nudge::default()
}

fn candidate_label(candidate: StartCandidate) -> String {
    match candidate {
        StartCandidate::AsImaged => "as imaged".to_string(),
        StartCandidate::PrincipalAxes(n) => format!("principal axes #{n}"),
        StartCandidate::Refined => "refined".to_string(),
        StartCandidate::AsExported => "as exported".to_string(),
    }
}

fn pick_shown<'a>(
    raw: (&'a Mesh, &'a [Vec3]),
    smooth: Option<&'a SmoothedMesh>,
    on: bool,
) -> (Geometry<'a>, bool) {
    let (mesh, normals) = raw;
    match smooth.filter(|_| on) {
        Some(m) => (
            Geometry {
                positions: m.positions.for_display(),
                normals: &m.normals,
                triangles: &mesh.triangles,
            },
            true,
        ),
        None => (Geometry::of(mesh, normals), false),
    }
}

fn length_slider<'a>(
    value: &'a mut f32,
    range: std::ops::RangeInclusive<f32>,
    units: &str,
) -> egui::Slider<'a> {
    egui::Slider::new(value, range)
        .suffix(format!(" {units}"))
        .custom_formatter(|v, _| notation::number(v, Unit::Length))
        .custom_parser(notation::parse)
}

fn fraction_slider(value: &mut f32) -> egui::Slider<'_> {
    egui::Slider::new(value, 0.0..=1.0).custom_formatter(|v, _| format!("{v:.2}"))
}

fn other_surface_slider(ui: &mut egui::Ui, opacity: &mut f32) {
    let slider = fraction_slider(opacity);
    let response = named_slider(ui, "other_opacity", "Other surface opacity", true, slider);
    let rail = egui::Rect::from_min_size(
        response.rect.min,
        egui::vec2(ui.spacing().slider_width, response.rect.height()),
    );
    demo::mark_part(&response, demo::Target::OtherOpacity, rail);
    response.on_hover_text("The surface without colours, in its own colour; 0 hides it");
}

fn named_slider(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash,
    name: impl Into<egui::WidgetText>,
    enabled: bool,
    slider: egui::Slider,
) -> egui::Response {
    ui.add_enabled(enabled, egui::Label::new(name));
    stable_ids(ui, salt, |ui| ui.add_enabled(enabled, slider))
}

/// `ui.push_id` is not enough: its child counts its automatic ids on from the parent's, so they
/// would still shift. Salts must be unique across the whole left panel: rows share their
/// parent's id, so two scopes with one salt would give their widgets the same ids.
fn stable_ids<R>(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let id = ui.make_persistent_id(salt);
    ui.scope_builder(egui::UiBuilder::new().id(id), add).inner
}

fn stable_text_edit<'t>(text: &'t mut String, salt: &str) -> egui::TextEdit<'t> {
    egui::TextEdit::singleline(text).id_salt(salt)
}

fn is_same(current: Option<&Arc<Prepared>>, seen: &Option<Weak<Prepared>>) -> bool {
    match (current, seen) {
        (Some(a), Some(w)) => std::ptr::eq(Arc::as_ptr(a), w.as_ptr()),
        (None, None) => true,
        _ => false,
    }
}

fn transformed_bounds(points: &[Vec3], m: Mat4) -> Option<(Vec3, Vec3)> {
    points
        .iter()
        .map(|&p| m.transform_point3(p))
        .fold(None, |b, q| match b {
            None => Some((q, q)),
            Some((lo, hi)) => Some((lo.min(q), hi.max(q))),
        })
}

fn to_px(v: f32) -> u32 {
    if v.is_finite() && v > 0.0 {
        v.round() as u32
    } else {
        0
    }
}

struct PanelTable {
    columns: usize,
    rows: usize,
    active: Option<usize>,
    one_line: bool,
}

const TABLE_CELL_MARGIN: egui::Margin = egui::Margin::symmetric(4, 2);

impl PanelTable {
    fn new(
        ui: &mut egui::Ui,
        headers: impl IntoIterator<Item = egui::RichText>,
        active: Option<usize>,
    ) -> Self {
        Self::headed(ui, headers.into_iter().collect(), active, None).0
    }

    fn choosing(
        ui: &mut egui::Ui,
        headers: impl IntoIterator<Item = egui::RichText>,
        active: usize,
        choice: &dyn Fn(usize) -> Result<String, String>,
    ) -> (Self, Option<usize>) {
        Self::headed(
            ui,
            headers.into_iter().collect(),
            Some(active),
            Some(choice),
        )
    }

    fn headed(
        ui: &mut egui::Ui,
        headers: Vec<egui::RichText>,
        active: Option<usize>,
        choice: Option<&dyn Fn(usize) -> Result<String, String>>,
    ) -> (Self, Option<usize>) {
        let columns = headers.len();
        let mut clicked = None;
        egui::Frame::new()
            .inner_margin(TABLE_CELL_MARGIN)
            .show(ui, |ui| match choice {
                None => equal_columns(ui, columns, |ui, k| {
                    header_label(ui, headers[k].clone(), egui::Sense::hover());
                }),
                Some(choice) => {
                    clicked = Self::choice_headers(ui, &headers, active, choice);
                }
            });
        let table = PanelTable {
            columns,
            rows: 0,
            active,
            one_line: false,
        };
        (table, clicked)
    }

    fn choice_headers(
        ui: &mut egui::Ui,
        headers: &[egui::RichText],
        active: Option<usize>,
        choice: &dyn Fn(usize) -> Result<String, String>,
    ) -> Option<usize> {
        let columns = headers.len();
        let gap = ui.spacing().item_spacing.x;
        let column = (ui.available_width() - gap * (columns as f32 - 1.0)) / columns as f32;
        let can: Vec<_> = (0..columns).map(choice).collect();
        let galleys: Vec<_> = headers
            .iter()
            .enumerate()
            .map(|(k, text)| {
                let mut text = text.clone().small();
                if Some(k) == active {
                    text = text.color(theme::SELECTED_TEXT);
                } else if can[k].is_err() {
                    text = text.color(theme::TEXT_WEAK);
                }
                header_galley(ui, text, column - 2.0 * HEADER_PAD.x)
            })
            .collect();
        let height = galleys.iter().map(|g| g.size().y).fold(0.0, f32::max) + 2.0 * HEADER_PAD.y;
        let track =
            egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), height));
        ui.painter().add(egui::epaint::RectShape::new(
            track.expand(2.0),
            5.0,
            ui.visuals().widgets.inactive.weak_bg_fill,
            ui.visuals().widgets.noninteractive.bg_stroke,
            egui::StrokeKind::Inside,
        ));
        let mut clicked = None;
        equal_columns(ui, columns, |ui, k| {
            let chosen = Some(k) == active;
            let sense = match can[k] {
                Ok(_) => egui::Sense::click(),
                Err(_) => egui::Sense::hover(),
            };
            let (rect, response) = ui.allocate_exact_size(egui::vec2(column, height), sense);
            let (fill, stroke) = if chosen {
                (theme::SELECTED, ui.visuals().selection.stroke)
            } else if can[k].is_ok() && response.hovered() {
                (
                    ui.visuals().widgets.hovered.weak_bg_fill,
                    egui::Stroke::NONE,
                )
            } else {
                (egui::Color32::TRANSPARENT, egui::Stroke::NONE)
            };
            ui.painter().add(egui::epaint::RectShape::new(
                rect,
                3.0,
                fill,
                stroke,
                egui::StrokeKind::Inside,
            ));
            let galley = galleys[k].clone();
            let at = egui::pos2(
                rect.right() - HEADER_PAD.x,
                rect.center().y - 0.5 * galley.size().y,
            );
            ui.painter().galley(at, galley, ui.visuals().text_color());
            match &can[k] {
                Ok(hover) => {
                    let response = response
                        .on_hover_text(hover)
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if response.clicked() && !chosen {
                        clicked = Some(k);
                    }
                }
                Err(reason) => {
                    response.on_hover_text(reason);
                }
            }
        });
        clicked
    }

    fn one_line(mut self) -> Self {
        self.one_line = true;
        self
    }

    fn row(
        &mut self,
        ui: &mut egui::Ui,
        name: impl Into<egui::WidgetText>,
        mut cell: impl FnMut(&mut egui::Ui, usize),
    ) -> egui::Response {
        let fill = if self.rows.is_multiple_of(2) {
            ui.visuals().faint_bg_color
        } else {
            egui::Color32::TRANSPARENT
        };
        self.rows += 1;
        let (columns, active, one_line) = (self.columns, self.active, self.one_line);
        egui::Frame::new()
            .fill(fill)
            .inner_margin(TABLE_CELL_MARGIN)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 1.0;
                let name = ui.label(name);
                equal_columns(ui, columns, |ui, k| {
                    ui.style_mut().override_text_style = Some(egui::TextStyle::Monospace);
                    if one_line {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    }
                    if active.is_some_and(|a| a != k) {
                        ui.visuals_mut().override_text_color = Some(theme::TEXT_WEAK);
                    }
                    cell(ui, k);
                });
                name
            })
            .inner
    }
}

const HEADER_PAD: egui::Vec2 = egui::vec2(2.0, 2.0);

fn header_label(ui: &mut egui::Ui, text: egui::RichText, sense: egui::Sense) -> egui::Response {
    let galley = header_galley(ui, text, ui.available_width());
    ui.add(egui::Label::new(galley).sense(sense).selectable(false))
}

fn header_galley(ui: &egui::Ui, text: egui::RichText, width: f32) -> Arc<egui::Galley> {
    let one_line = |ui: &egui::Ui, word: &str| {
        let job = egui::WidgetText::from(word).into_layout_job(
            ui.style(),
            egui::FontSelection::Default,
            ui.text_valign(),
        );
        ui.fonts_mut(|fonts| fonts.layout_job(Arc::unwrap_or_clone(job)))
            .size()
            .x
    };
    let widest_word = text
        .text()
        .split_whitespace()
        .map(|word| one_line(ui, word))
        .fold(0.0, f32::max);
    let mut job = Arc::unwrap_or_clone(egui::WidgetText::from(text).into_layout_job(
        ui.style(),
        egui::FontSelection::Default,
        ui.text_valign(),
    ));
    job.wrap.max_width = width.max(widest_word);
    job.halign = egui::Align::RIGHT;
    ui.fonts_mut(|fonts| fonts.layout_job(job))
}

/// `ui.columns` would justify the cells, stretching the spaces of a wrapped value, and would
/// widen every column to its widest cell.
fn equal_columns(ui: &mut egui::Ui, count: usize, mut cell: impl FnMut(&mut egui::Ui, usize)) {
    let gap = ui.spacing().item_spacing.x;
    let width = ui.available_width();
    let column = (width - gap * (count as f32 - 1.0)) / count as f32;
    let top_left = ui.cursor().min;
    let mut height = 0.0_f32;
    for k in 0..count {
        let left = top_left.x + k as f32 * (column + gap);
        let rect = egui::Rect::from_min_max(
            egui::pos2(left, top_left.y),
            egui::pos2(left + column, ui.max_rect().bottom()),
        );
        let mut column_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::top_down(egui::Align::Max)),
        );
        cell(&mut column_ui, k);
        height = height.max(column_ui.min_rect().height());
    }
    ui.advance_cursor_after_rect(egui::Rect::from_min_size(
        top_left,
        egui::vec2(width, height),
    ));
}

const SECTION_GAP: f32 = 6.0;
const SUBSECTION_GAP: f32 = 8.0;

fn section_heading(ui: &mut egui::Ui, title: &str) {
    ui.label(egui::RichText::new(title).heading().strong());
}

fn named_combo(
    ui: &mut egui::Ui,
    id: &str,
    name: &str,
    selected: impl Into<egui::WidgetText>,
    about: &str,
    add: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        let label = ui.label(name);
        let width = ui.available_width().min(ui.spacing().combo_width);
        let menu = egui::ComboBox::from_id_salt(id)
            .width(width)
            .selected_text(selected)
            .show_ui(ui, add)
            .response;
        if !about.is_empty() {
            label.on_hover_text(about);
            menu.on_hover_text(about);
        }
    });
}

fn radio_group(ui: &mut egui::Ui, label: &str, options: &[&str], add: impl FnOnce(&mut egui::Ui)) {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text = |text: &str, font: egui::FontId| {
        ui.painter()
            .layout_no_wrap(text.to_string(), font, egui::Color32::PLACEHOLDER)
            .size()
            .x
    };
    let spacing = ui.spacing();
    let radio = spacing.icon_width + spacing.icon_spacing;
    let across = spacing.item_spacing.x;
    let row = text(label, egui::TextStyle::Body.resolve(ui.style()))
        + options
            .iter()
            .map(|option| across + radio + text(option, font.clone()))
            .sum::<f32>();
    if row <= ui.available_width() {
        ui.horizontal(|ui| {
            ui.label(label);
            add(ui);
        });
    } else {
        ui.label(label);
        ui.indent(label, add);
    }
}

fn heading_with_hide(ui: &mut egui::Ui, title: &str, hideable: bool, command: Command) -> bool {
    ui.horizontal(|ui| {
        section_heading(ui, title);
        if !hideable {
            return false;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let hide = ui.small_button("Hide panel");
            let about = "Hides this whole panel and gives the 3D view its room; the bar above \
                         the view brings it back";
            command_hover(hide, command, about, "").clicked()
        })
        .inner
    })
    .inner
}

fn section_break(ui: &mut egui::Ui) {
    ui.add_space(SECTION_GAP);
    ui.separator();
}

fn subheading(ui: &mut egui::Ui, title: impl Into<String>) {
    ui.add_space(SUBSECTION_GAP);
    let font = theme::bold_font(ui.ctx(), theme::SIZE_BODY);
    ui.label(egui::RichText::new(title.into()).font(font).strong());
}

fn ranked(ui: &egui::Ui, text: &str, marked: bool) -> egui::WidgetText {
    let Some((rank, rest)) = text.split_once("  ").filter(|_| !marked) else {
        return text.into();
    };
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    let format = |color| egui::TextFormat::simple(font.clone(), color);
    job.append(&format!("{rank}  "), 0.0, format(theme::TEXT_WEAK));
    job.append(rest, 0.0, format(ui.visuals().text_color()));
    job.into()
}

fn refusal_text(readiness: &Result<(), Refusal>) -> String {
    readiness
        .as_ref()
        .err()
        .map_or_else(String::new, ToString::to_string)
}

const SAVE_BUTTONS_MARGIN: i8 = 6;

fn closed_group(
    ui: &mut egui::Ui,
    id: &str,
    title: impl Into<String>,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    ui.add_space(SUBSECTION_GAP);
    egui::CollapsingHeader::new(egui::RichText::new(title).strong())
        .id_salt(id)
        .default_open(false)
        .show(ui, add_contents);
}

fn panel_body<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let scroll = ui.spacing().scroll;
    let bar = (scroll.bar_width + scroll.bar_inner_margin).ceil() as i8;
    let out = egui::ScrollArea::both()
        .auto_shrink(false)
        .content_margin(egui::Margin {
            right: bar,
            ..egui::Margin::ZERO
        })
        .show(ui, add_contents);
    let view = out.inner_rect;
    let hidden_below = out.content_size.y - out.state.offset.y - view.height();
    if hidden_below > 1.0 {
        let fade = egui::Rect::from_min_max(
            egui::pos2(view.left(), view.bottom() - PANEL_FADE),
            view.right_bottom(),
        );
        let fill = ui.visuals().panel_fill;
        let mut mesh = egui::Mesh::default();
        let clear = egui::Color32::TRANSPARENT;
        mesh.colored_vertex(fade.left_top(), clear);
        mesh.colored_vertex(fade.right_top(), clear);
        mesh.colored_vertex(fade.right_bottom(), fill);
        mesh.colored_vertex(fade.left_bottom(), fill);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        ui.painter().add(egui::Shape::mesh(mesh));
    }
    out.inner
}

const PANEL_FADE: f32 = 18.0;

const FIRST_STEPS_WIDTH: f32 = 440.0;

fn centred_paragraphs(ui: &mut egui::Ui, rect: egui::Rect, paragraphs: Vec<Vec<egui::RichText>>) {
    centred_block(ui, rect, paragraphs, Vec::new());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartChoice {
    ReopenLast,
    Example,
    Manual,
    Method,
    Demo,
}

const DEMO_TITLE: &str = "Watch a demo";
const DEMO_HOVER: &str =
    "A tour of the example, about a minute and a half: a pointer shows each view, each fit, \
     the camera, the numbers and the buttons that save. Surfaces of your own are set aside and \
     come back as they were. Space pauses it, the arrows step on and back, and any other key \
     or a click outside its caption stops it";

const METHOD_TITLE: &str = "How Phenomesh compares";

const METHOD_HOVER: &str = "How the surfaces are aligned and what the numbers measure";
const MANUAL_HOVER: &str = "Each step in plain words, in a panel that stays open beside your work";

const VIEW_MIN_BESIDE_MANUAL: f32 = 360.0;

const MANUAL_NUMBERS_ASIDE: &str =
    "Numbers is set aside while the manual is open: the window is too narrow for both.";

const MANUAL_CONTENTS_HEIGHT: f32 = 320.0;

const METHOD_WIDTH: f32 = 420.0;

const METHOD_MARGIN: f32 = 48.0;

const METHOD_BACKDROP_ALPHA: u8 = 150;

const METHOD_HEAD_HEIGHT: f32 = 48.0;

const METHOD_PARAGRAPH_GAP: f32 = 10.0;

fn method_paragraphs(names: &SurfaceNames) -> Vec<(&'static str, String)> {
    [
        (
            "Preparing",
            "Each hole whose edge can be traced is filled, fanned from its centre, and a surface \
             turned inside out is flipped so its normals point out. Files warns about a surface \
             that stays open; pointing at a file name shows its triangles.",
        ),
        (
            "Aligning",
            "{2} is moved onto {1}, the reference; {1} never moves. The starting poses are {2} as \
             exported and the four ways of laying its principal axes on {1}'s. A short ICP \
             (iterative closest point: pair each point with the nearest on the other surface, \
             move to close the pairs, repeat) picks the best, and ICP on 20,000 points sampled \
             from each surface refines it. Rigid allows \
             rotation and translation only, so a size difference stays visible. Scaled adds one \
             uniform scale and leaves the farthest 10% of point pairs out. As exported moves \
             nothing.",
        ),
        (
            "Distance",
            "Every vertex of each surface gets its signed distance to the other surface: positive \
             where the vertex lies outside it, negative inside. The averages weigh each vertex by \
             the surface area around it; the mean signed distance is taken from {1}'s vertices, \
             and the Hausdorff distance is the largest distance either way.",
        ),
        (
            "Volume",
            "Both surfaces are voxelized on one grid, so their overlap, Dice and Jaccard come from \
             the same cells. The volume ratio, {2} over {1}, includes the fit's scale.",
        ),
        (
            "Thickness",
            "Rays leave each vertex inward until they meet the far wall. Each file is measured in \
             its own units, without the Scaled fit's scale, so a sheet's thickness is compared as \
             measured.",
        ),
        (
            "Nested",
            "On the comparison's grid, the cells inside both surfaces make the overlap and the \
             cells inside either make one outer surface. Each patch of the outer surface takes \
             the colour of the surface that lies outside there, or the overlap's colour where \
             the two meet; a patch under three voxels across joins what surrounds it. Lines run \
             from each surface's own patches inward to the overlap, no farther than the max \
             gap, so a long line marks a wide gap. Crosses mark the patches where one surface \
             lies outside the other, so they read without colour. The picture is as coarse as \
             the voxel size, which its caption states. It follows Figure 6 of UNC technical \
             report TR04-029.",
        ),
        (
            "Scale bar",
            "The 3D view is a perspective one, so its scale bar holds at the depth of the view's \
             centre only: what lies nearer looks larger, what lies farther smaller.",
        ),
    ]
    .into_iter()
    .map(|(lead, text)| (lead, names.fill(text)))
    .collect()
}

const PRIMARY_BUTTON_HEIGHT: f32 = 30.0;

const BOLD_PRIMARY_LABEL_ALLOWANCE: f32 = 8.0;

fn primary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let font = theme::bold_font(ui.ctx(), theme::SIZE_BODY);
    let button = egui::Button::new(
        egui::RichText::new(label)
            .font(font)
            .color(theme::ON_ACCENT),
    )
    .fill(theme::ACCENT)
    .stroke(egui::Stroke::NONE)
    .min_size(egui::vec2(0.0, PRIMARY_BUTTON_HEIGHT));
    let response = ui.add(button);
    if response.has_focus() || response.hovered() {
        let ring = ui.visuals().widgets.active.bg_stroke;
        let ring = if response.has_focus() {
            ring
        } else {
            egui::Stroke::new(1.0, ring.color)
        };
        ui.painter().rect_stroke(
            response.rect.expand(1.0),
            5.0,
            ring,
            egui::StrokeKind::Outside,
        );
    }
    response
}

const EXAMPLE_QUESTION: &str =
    "The example takes the place of your surfaces. They are then called WT and KO, and nudges, \
     refined fits and the voxel size start again. Your files are not changed: Recent pairs, \
     under Other files, opens them again.";

const EXAMPLE_HOVER: &str = "Two whole mouse brains from Pleiad, a wild type (WT_2) and a \
                             knockout (KO_7), built into Phenomesh to try every view";

fn centred_block(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    paragraphs: Vec<Vec<egui::RichText>>,
    buttons: Vec<Vec<(&str, String)>>,
) -> Option<usize> {
    let width = FIRST_STEPS_WIDTH.min(rect.width() - 32.0);
    let layout = |parts: Vec<egui::RichText>| {
        let mut job = egui::text::LayoutJob::default();
        for part in parts {
            let font = egui::FontSelection::Default;
            part.append_to(&mut job, ui.style(), font, egui::Align::LEFT);
        }
        job.wrap.max_width = width;
        ui.painter().layout_job(job)
    };
    let galleys: Vec<_> = paragraphs.into_iter().map(layout).collect();
    let across = ui.spacing().item_spacing.x;
    let mut rows: Vec<Vec<(usize, &str, String)>> = Vec::new();
    let mut count = 0;
    for row in buttons {
        let mut line: Vec<(usize, &str, String)> = Vec::new();
        for (label, hover) in row {
            let labels: Vec<&str> = line.iter().map(|(_, l, _)| *l).chain([label]).collect();
            if !line.is_empty()
                && buttons_width(ui, &labels, across) + BOLD_PRIMARY_LABEL_ALLOWANCE > width
            {
                rows.push(std::mem::take(&mut line));
            }
            line.push((count, label, hover));
            count += 1;
        }
        rows.push(line);
    }
    let gap = 8.0;
    let mut height =
        galleys.iter().map(|g| g.size().y).sum::<f32>() + gap * (galleys.len() - 1) as f32;
    let row = ui.spacing().interact_size.y;
    for i in 0..rows.len() {
        height += gap
            + if i == 0 {
                PRIMARY_BUTTON_HEIGHT.max(row)
            } else {
                row
            };
    }
    let block = egui::Rect::from_center_size(rect.center(), egui::vec2(width, height));
    ui.scope_builder(egui::UiBuilder::new().max_rect(block), |ui| {
        ui.spacing_mut().item_spacing.y = gap;
        for galley in galleys {
            ui.label(galley);
        }
        let mut clicked = None;
        for row in rows {
            ui.horizontal(|ui| {
                for (index, label, hover) in row {
                    let button = if index == 0 {
                        primary_button(ui, label)
                    } else {
                        ui.button(label)
                    };
                    if button.on_hover_text(hover).clicked() {
                        clicked = Some(index);
                    }
                }
            });
        }
        clicked
    })
    .inner
}

fn opening_note(ui: &mut egui::Ui, rect: egui::Rect, files: &[&Path]) {
    let width = FIRST_STEPS_WIDTH.min(rect.width() - 32.0);
    let font = egui::TextStyle::Heading.resolve(ui.style());
    let row = ui
        .text_style_height(&egui::TextStyle::Heading)
        .max(ui.spacing().interact_size.y);
    let gap = ui.spacing().item_spacing.y;
    let height = files.len() as f32 * (row + gap) - gap;
    let block = egui::Rect::from_center_size(rect.center(), egui::vec2(width, height));
    ui.scope_builder(egui::UiBuilder::new().max_rect(block), |ui| {
        for path in files {
            ui.horizontal(|ui| {
                ui.spinner();
                let room = ui.available_width();
                let line = |name: &str| format!("Opening {name}…");
                let name = elide_middle(&recent::with_folder(path), |name| {
                    let galley = ui.painter().layout_no_wrap(
                        line(name),
                        font.clone(),
                        egui::Color32::PLACEHOLDER,
                    );
                    galley.size().x <= room
                });
                ui.heading(line(&name));
            });
        }
    });
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into(),
    )
}

fn elide_to_width(ui: &egui::Ui, text: &str) -> String {
    elide_to_width_as(ui, text, egui::TextStyle::Body)
}

fn elide_to_width_as(ui: &egui::Ui, text: &str, style: egui::TextStyle) -> String {
    let font = style.resolve(ui.style());
    let room = ui.available_width();
    elide_middle(text, |text| {
        let galley =
            ui.painter()
                .layout_no_wrap(text.to_string(), font.clone(), egui::Color32::PLACEHOLDER);
        galley.size().x <= room
    })
}

fn elide_middle(text: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(text) {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let elided = |keep: usize| {
        let head: String = chars[..keep.div_ceil(2)].iter().collect();
        let tail: String = chars[chars.len() - keep / 2..].iter().collect();
        format!("{head}…{tail}")
    };
    let (mut fitting, mut too_long) = (0, chars.len());
    while too_long - fitting > 1 {
        let mid = (fitting + too_long) / 2;
        if fits(&elided(mid)) {
            fitting = mid;
        } else {
            too_long = mid;
        }
    }
    elided(fitting)
}

fn max_png_side(rs: Option<&egui_wgpu::RenderState>) -> u32 {
    rs.map_or_else(
        || wgpu::Limits::default().max_texture_dimension_2d,
        |rs| rs.device.limits().max_texture_dimension_2d,
    )
}

const VIEWFINDER_EDGE: egui::Color32 = egui::Color32::from_gray(170);

fn paint_viewfinder(painter: &egui::Painter, view: egui::Rect, frame: egui::Rect, note: &str) {
    let dim = egui::Color32::from_black_alpha(150);
    let bands = [
        egui::Rect::from_min_max(view.min, egui::pos2(view.max.x, frame.min.y)),
        egui::Rect::from_min_max(egui::pos2(view.min.x, frame.max.y), view.max),
        egui::Rect::from_min_max(
            egui::pos2(view.min.x, frame.min.y),
            egui::pos2(frame.min.x, frame.max.y),
        ),
        egui::Rect::from_min_max(
            egui::pos2(frame.max.x, frame.min.y),
            egui::pos2(view.max.x, frame.max.y),
        ),
    ];
    for band in bands.into_iter().filter(|b| b.is_positive()) {
        painter.rect_filled(band, 0.0, dim);
    }
    let edge = egui::Stroke::new(1.0, VIEWFINDER_EDGE);
    painter.rect_stroke(frame, 0.0, edge, egui::StrokeKind::Inside);
    let font = egui::FontId::proportional(theme::SIZE_CAPTION);
    let note = painter.layout_no_wrap(note.into(), font, theme::VIEW_TEXT_WEAK);
    let room = note.size() + egui::vec2(16.0, 12.0);
    if let Some(band) = [bands[1], bands[2]]
        .into_iter()
        .find(|b| b.width() >= room.x && b.height() >= room.y)
    {
        let at = band.center() - note.size() / 2.0;
        painter.galley(at, note, theme::VIEW_TEXT_WEAK);
    }
}

const VIEWFINDER_NOTE: &str = "Dimmed: left out of the PNGs";
const MOVIE_VIEWFINDER_NOTE: &str = "The movie turns the whole pair once. Dimmed: left out";

fn spinner_with(ui: &mut egui::Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.add(egui::Spinner::new());
        ui.label(text);
    });
}

fn report_line(r: &crate::repair::MeshReport) -> (String, bool) {
    if !r.closed() {
        (
            format!(
                "{} holes could not be filled — volume and overlap unreliable",
                r.holes_unfilled
            ),
            true,
        )
    } else if r.holes_filled > 0 {
        (
            format!("closed after filling {} holes", r.holes_filled),
            false,
        )
    } else {
        ("closed".to_string(), false)
    }
}

fn describe_error(e: &CompareError) -> String {
    e.to_string()
}

fn describe_inactive_fit_error(e: &CompareError) -> String {
    match e {
        CompareError::Grid(GridError::TooLarge { cells, .. }) => {
            format!("the files' own coordinates are too far apart for one grid ({cells} cells)")
        }
        _ => describe_error(e),
    }
}

fn object_rows(rows: &[MetricRow]) -> (Vec<&MetricRow>, Vec<&MetricRow>) {
    let wt = rows.iter().filter(|r| r.name.starts_with("s1_")).collect();
    let ko = rows.iter().filter(|r| r.name.starts_with("s2_")).collect();
    (wt, ko)
}

fn comparison_label(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "assd" => (
            "Mean surface distance (ASSD)",
            "Average symmetric surface distance: the mean distance from each surface to the \
             other, over both surfaces and weighted by area. 0 when they coincide.",
        ),
        "rms_surface_distance" => (
            "RMS surface distance",
            "The root mean square of the same distances as the mean surface distance, so large \
             local gaps count for more.",
        ),
        "hausdorff" => (
            "Hausdorff",
            "The largest distance from a point of either surface to the other: the single worst \
             spot, which one stray fragment can set.",
        ),
        "hausdorff_95" => (
            "Hausdorff 95 %",
            "The distance that 95 % of each surface's area stays within (the larger of the two), \
             so a stray fragment does not set it.",
        ),
        "mean_signed_distance_s1_to_s2" => (
            "Mean signed distance (+ = {1} outside {2})",
            "The area-weighted mean distance from {1}'s surface to {2}'s, positive where {1} lies \
             outside {2}. Positive means {2} sits mostly inside {1}; negative, mostly outside it.",
        ),
        "volume_ratio_s2_s1" => (
            "Volume ratio {2} / {1} (after fit scale)",
            "{2}'s volume over {1}'s, with {2} at the fit's scale: the real ratio under Rigid and \
             As exported, close to 1 under Scaled by construction.",
        ),
        "dice" => (
            "Dice",
            "Overlap of the two volumes on the voxel grid: twice the shared volume over the sum \
             of both. 1 when they are identical, 0 when they share nothing.",
        ),
        "jaccard" => (
            "Jaccard",
            "The shared volume over the combined volume, on the same grid as Dice and never \
             above it. 1 when they are identical, 0 when they share nothing.",
        ),
        _ => return None,
    })
}

fn fit_note(kind: FitKind) -> &'static str {
    match kind {
        FitKind::Rigid => {
            "Rotates and shifts {2} onto {1} without changing its size, so a size difference \
             stays visible in the view and the numbers. The default."
        }
        FitKind::Scaled => {
            "Also scales {2} by the one factor shown, so its size matches {1}'s and what remains \
             is a difference of shape. Use it once you know the sizes differ."
        }
        FitKind::AsExported => {
            "No fitting: {2} stays where its file puts it. For surfaces already registered to \
             one atlas or coordinate system, where the position itself means something."
        }
    }
}

fn overlap_note(voxel: f32, units: &str) -> String {
    let voxel = notation::quantity(Some(f64::from(voxel)), Measure::new(Unit::Length, units));
    format!(
        "Dice and Jaccard on a {voxel} voxel grid. Thin sheets: small offsets push both toward 0."
    )
}

fn scaled_fit_line(scale: f64) -> String {
    format!("Scaled fit's scale: {}", notation::scale_factor(scale))
}

fn object_label(name: &str) -> String {
    match &name[3..] {
        "volume" => "Volume",
        "area" => "Surface area",
        "centroid_x" => "Centroid x",
        "centroid_y" => "Centroid y",
        "centroid_z" => "Centroid z",
        "pca_sd_1" => "Principal SD 1",
        "pca_sd_2" => "Principal SD 2",
        "pca_sd_3" => "Principal SD 3",
        "thickness_mean" => "Wall thickness, mean",
        "thickness_median" => "Wall thickness, median",
        "thickness_p95" => "Wall thickness, 95th percentile",
        "closed" => "Closed",
        other => other,
    }
    .to_string()
}

fn fit_independent_value(row: &MetricRow) -> Option<f64> {
    row.values.into_iter().flatten().next()
}

fn row_name(name: &str, measure: Measure) -> String {
    match measure.suffix() {
        unit if unit.is_empty() => name.to_string(),
        unit => format!("{name}, {unit}"),
    }
}

fn number_cell(v: Option<f64>, unit: Unit, unavailable: Option<&str>) -> (String, Option<String>) {
    if let Some(v) = v {
        return (notation::number(v, unit), None);
    }
    let reason = match unavailable {
        Some(reason) => format!("Not available: {reason}"),
        None => "Not computed for this fit".to_string(),
    };
    (notation::MISSING.to_string(), Some(reason))
}

pub fn run() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Phenomesh")
            .with_app_id("phenomesh")
            .with_inner_size([1600.0, 1000.0])
            .with_min_inner_size(MIN_WINDOW_SIZE)
            .with_icon(window_icon()),
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: wgpu_configuration(),
        ..Default::default()
    };
    let settings = palette::settings_path();
    if let Some(path) = &settings {
        if let Err(e) = palette::adopt_pre_rename_config(path) {
            log::warn!("could not copy settings from the old compare-objects folder: {e}");
        }
    }
    eframe::run_native(
        "Phenomesh",
        options,
        Box::new(move |cc| Ok(Box::new(CompareApp::new(cc, settings)))),
    )
}

fn window_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../../packaging/phenomesh.png"))
        .expect("the bundled icon is a valid PNG")
}

fn wgpu_configuration() -> egui_wgpu::WgpuConfiguration {
    let mut config = egui_wgpu::WgpuConfiguration::default();
    if let egui_wgpu::WgpuSetup::CreateNew(c) = &mut config.wgpu_setup {
        c.instance_descriptor.backends = match wgpu::Backends::from_env() {
            Some(b) if !b.is_empty() => b,
            _ => NATIVE_BACKEND,
        };
    }
    config
}

#[cfg(target_os = "macos")]
const NATIVE_BACKEND: wgpu::Backends = wgpu::Backends::METAL;
#[cfg(target_os = "windows")]
const NATIVE_BACKEND: wgpu::Backends = wgpu::Backends::VULKAN.union(wgpu::Backends::DX12);
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const NATIVE_BACKEND: wgpu::Backends = wgpu::Backends::VULKAN;

#[cfg(test)]
mod tests {

    #[test]
    fn the_window_icon_is_the_packaged_icon() {
        let icon = super::window_icon();
        assert_eq!((icon.width, icon.height), (256, 256));
    }

    use super::*;
    use crate::align::Similarity;
    use crate::batch::Group;
    use crate::nested::Strand;
    use crate::stl::write_stl_binary;
    use crate::test_support::{
        example_stl, tetra, uv_sphere, write_pleiad_obj, write_scene, write_sphere, TempDir,
    };
    use chain::NestedState;
    use colormap::{lut_diverging, lut_sequential};
    use drop::{drop_rule, DROP_LEFT_OUT};
    use glam::{DVec3, Vec3};
    use look::{NestedLook, OverlayLook, ThicknessLook, Voxel};
    use palette::{load_settings, matching_preset, save_settings, Palette, Preset, Rgb, Settings};
    use render::{LayerDraw, Slot, Style};
    use shown::{overlay_layers, STRAND_WIDTH_POINTS};
    use std::time::{Duration, Instant};

    fn open_alone(app: &mut CompareApp, role: Role, path: PathBuf) {
        app.open(role, path);
        pump_until(app, Duration::from_secs(30), |a| {
            a.chain.object(role).is_some() && settled(a)
        });
    }

    fn stepped_app() -> CompareApp {
        CompareApp {
            chain: Chain::stepped(),
            ..CompareApp::default()
        }
    }

    fn pump_until(app: &mut CompareApp, limit: Duration, done: impl Fn(&CompareApp) -> bool) {
        let start = Instant::now();
        while !done(app) {
            assert!(start.elapsed() < limit, "timed out waiting for the app");
            if !app.chain.run_started() {
                std::thread::sleep(Duration::from_millis(5));
            }
            app.pump();
        }
    }

    fn settled(app: &CompareApp) -> bool {
        app.chain.busy().is_empty()
    }

    fn compared_and_settled(app: &CompareApp) -> bool {
        app.chain.results().comparisons.is_some() && settled(app)
    }

    fn fail_the_comparison(app: &mut CompareApp) {
        let far = Nudge {
            shift: [1e7, 0.0, 0.0],
            ..Nudge::default()
        };
        for kind in FitKind::ALL {
            app.set_nudge(kind, far);
        }
        app.chain.set_debounce(Duration::ZERO);
        pump_until(app, Duration::from_secs(60), |a| {
            settled(a) && a.chain.results().compare_error.is_some()
        });
    }

    fn draws_no_lines(app: &CompareApp) -> bool {
        let draw = app.strand_draw();
        !draw.show_strands && !draw.show_crosses
    }

    fn compare_at(app: &mut CompareApp, voxel: f32) {
        app.chain.set_debounce(Duration::ZERO);
        set_voxel_accepted(app, voxel);
    }

    fn compare_again(app: &mut CompareApp) {
        let first = app.chain.results().comparisons.cloned().unwrap();
        compare_at(app, 0.9 * app.chain.current_voxel().unwrap());
        pump_until(app, Duration::from_secs(60), |x| {
            settled(x)
                && x.chain
                    .results()
                    .comparisons
                    .is_some_and(|c| !Arc::ptr_eq(c, &first))
        });
    }

    fn set_voxel_accepted(app: &mut CompareApp, voxel: f32) {
        app.set_voxel(voxel);
        assert_eq!(
            app.chain.results().voxel_error,
            None,
            "voxel {voxel} refused"
        );
    }

    fn row(app: &CompareApp, name: &str) -> MetricRow {
        let c = app.chain.results().comparisons.expect("comparisons ready");
        c.rows.iter().find(|r| r.name == name).unwrap().clone()
    }

    #[test]
    fn view_frames_new_objects_and_draws_ko_at_the_active_pose() {
        let dir = TempDir::new("view-frame");
        let a = write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0);
        let b = write_sphere(&dir, "b.stl", Vec3::new(200.0, 0.0, 0.0), 20.0);
        let mut app = stepped_app();
        app.open(Role::Wt, a);
        pump_until(&mut app, Duration::from_secs(30), |x| {
            x.chain.object(Role::Wt).is_some()
        });
        app.frame_new_objects();
        assert!(app.camera.target.abs_diff_eq(Vec3::ZERO, 0.5));
        assert_eq!(
            app.shown().layers().len(),
            1,
            "KO is not drawn before it is aligned"
        );

        app.camera.orbit(30.0, -10.0);
        let (yaw, pitch) = (app.camera.yaw, app.camera.pitch);
        app.open(Role::Ko, b);
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.chain.results().fits.is_some()
        });
        let fits = *app.chain.results().fits.unwrap();
        let layers = app.shown().layers();
        assert_eq!(layers.len(), 2);
        assert_eq!(layers[1].key, LayerKey::Ko);
        assert_eq!(layers[1].model, fits[FitKind::Rigid].pose.to_mat4());

        app.frame_new_objects();
        assert!(
            app.camera.target.abs_diff_eq(Vec3::ZERO, 2.0),
            "{}",
            app.camera.target
        );
        assert_eq!((app.camera.yaw, app.camera.pitch), (yaw, pitch));

        let cam = app.camera;
        assert!(app.chain.select_fit(FitKind::Scaled));
        app.frame_new_objects();
        assert_eq!(app.camera, cam);
        assert_eq!(
            app.shown().layers()[1].model,
            fits[FitKind::Scaled].pose.to_mat4()
        );
    }

    #[test]
    fn overlay_is_the_default_view_and_its_look_shapes_the_layers() {
        let app = stepped_app();
        assert_eq!(app.look.view, ViewMode::Overlay);
        assert!(ViewMode::Overlay.available(false));
        let look = app.look.overlay;
        assert_eq!(
            (look.wt_opacity, look.ko_opacity, look.show_wt, look.show_ko),
            (0.3, 0.8, true, true)
        );

        let pose = Mat4::from_translation(Vec3::new(3.0, 0.0, 0.0));
        assert_eq!(
            overlay_layers(&look, true, Some(pose)),
            [
                LayerDraw {
                    key: LayerKey::Wt,
                    model: Mat4::IDENTITY,
                    style: Style::Swatch(Swatch::Wt),
                    opacity: 0.3,
                },
                LayerDraw {
                    key: LayerKey::Ko,
                    model: pose,
                    style: Style::Swatch(Swatch::Ko),
                    opacity: 0.8,
                },
            ]
        );

        let hide_wt = OverlayLook {
            show_wt: false,
            ko_opacity: 0.6,
            ..look
        };
        let layers = overlay_layers(&hide_wt, true, Some(pose));
        assert_eq!(layers.len(), 1);
        assert_eq!((layers[0].key, layers[0].opacity), (LayerKey::Ko, 0.6));
        let hide_ko = OverlayLook {
            show_ko: false,
            ..look
        };
        assert_eq!(overlay_layers(&hide_ko, true, Some(pose)).len(), 1);
        assert_eq!(overlay_layers(&look, true, None).len(), 1);
        assert!(overlay_layers(&look, false, None).is_empty());
    }

    #[test]
    fn view_extents_round_to_whole_pixels_and_collapse_to_zero() {
        assert_eq!(to_px(99.6), 100);
        assert_eq!(to_px(0.0), 0);
        assert_eq!(to_px(-3.0), 0);
        assert_eq!(to_px(f32::NAN), 0);
    }

    #[test]
    fn report_lines() {
        use crate::repair::MeshReport;
        let r = |filled, unfilled| MeshReport {
            holes_filled: filled,
            holes_unfilled: unfilled,
            ..Default::default()
        };
        assert_eq!(report_line(&r(0, 0)), ("closed".to_string(), false));
        assert_eq!(
            report_line(&r(2, 0)),
            ("closed after filling 2 holes".to_string(), false)
        );
        let (text, warn) = report_line(&r(1, 3));
        assert!(warn && text.starts_with("3 holes could not be filled"));
    }

    pub(super) fn compared_spheres(tag: &str) -> (CompareApp, TempDir) {
        let dir = TempDir::new(tag);
        let a = write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0);
        let b = write_sphere(&dir, "b.stl", Vec3::new(1.0, 0.0, 0.0), 22.0);
        let mut app = stepped_app();
        app.open(Role::Wt, a);
        app.open(Role::Ko, b);
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.chain.results().comparisons.is_some() && settled(x)
        });
        (app, dir)
    }

    fn scalar_parts(style: Style) -> (render::MapKind, f32, f32, Option<f32>) {
        match style {
            Style::Scalar {
                map,
                min,
                max,
                contour,
            } => (map, min, max, contour),
            other => panic!("not a scalar style: {other:?}"),
        }
    }

    #[test]
    fn distance_and_thickness_need_comparisons_and_fall_back_without_them() {
        for mode in [ViewMode::Distance, ViewMode::Thickness] {
            assert!(!mode.available(false) && mode.available(true));
        }
        assert!(ViewMode::Nested.available(true) && !ViewMode::Nested.available(false));

        let mut app = stepped_app();
        app.look.view = ViewMode::Distance;
        app.pump();
        assert_eq!(app.look.view, ViewMode::Overlay, "no comparisons yet");
        assert!(
            app.shown().scalars().is_none()
                && app.shown().color_bar(&app.units, &app.names).is_none()
        );
    }

    #[test]
    fn the_distance_sliders_hold_on_identical_surfaces() {
        let dir = TempDir::new("flat-distance");
        let a = write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0);
        let mut app = stepped_app();
        app.open(Role::Wt, a.clone());
        app.open(Role::Ko, a);
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.chain.results().comparisons.is_some() && settled(x)
        });
        app.look.view = ViewMode::Distance;
        let extent = app.shown().scalars().unwrap().extent;
        assert!(extent < 1e-6, "{extent}");
        app.shown().force_extent(0.0);
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        for (label, i) in [("Range ±", 0), ("Contour spacing", 1)] {
            let out = h.step(&mut app, vec![]);
            let text = painted(&out, label);
            assert_eq!(text.len(), 1, "{label}: {text:?}");
            h.click(&mut app, text[0].left_bottom() + egui::vec2(30.0, 12.0));
            assert_eq!(app.shown().scalars().unwrap().extent, 0.0);
            let (range, spacing) = app.look.distance.in_units(0.0);
            let set = [range, spacing.length()][i];
            assert!(matches!(set, AutoOr::Set(v) if v > 0.0), "{label}: {set:?}");
        }
    }

    #[test]
    fn distance_view_colours_the_shown_surface_and_hides_the_other_by_default() {
        let (mut app, _dir) = compared_spheres("distance-view");
        app.look.view = ViewMode::Distance;
        let extent = app.shown().scalars().expect("scalars shown").extent;
        assert!(extent > 0.5, "{extent}");

        let layers = app.shown().layers();
        assert_eq!(layers.len(), 1, "other surface opacity defaults to 0");
        assert_eq!((layers[0].key, layers[0].opacity), (LayerKey::Wt, 1.0));
        let (map, min, max, contour) = scalar_parts(layers[0].style);
        assert_eq!(
            (map, min, max),
            (render::MapKind::Diverging, -extent, extent)
        );
        assert_eq!(contour, Some(extent / 5.0));

        app.look.distance.range = Size::times(0.5);
        app.look.distance.spacing = Size::times(0.1);
        let (_, min, max, contour) = scalar_parts(app.shown().scalar_style().unwrap());
        let range = 0.5 * extent;
        assert_eq!((min, max, contour), (-range, range, Some(0.1 * extent)));
        app.look.distance.spacing = Size::times(0.0);
        assert_eq!(scalar_parts(app.shown().scalar_style().unwrap()).3, None);

        let bar = app.shown().color_bar(&app.units, &app.names).unwrap();
        assert_eq!(
            (bar.min, bar.max, bar.units.as_str()),
            (-range, range, "µm")
        );
        assert!(bar.note.is_some());

        app.look.distance.other_opacity = 0.3;
        let layers = app.shown().layers();
        assert_eq!(layers.len(), 2);
        assert_eq!(
            (layers[1].key, layers[1].style, layers[1].opacity),
            (LayerKey::Ko, Style::Swatch(Swatch::Ko), 0.3)
        );
        assert_eq!(layers[1].model, app.chain.ko_model().unwrap());

        app.look.distance.show = Role::Ko;
        let layers = app.shown().layers();
        assert_eq!((layers[0].key, layers[1].key), (LayerKey::Ko, LayerKey::Wt));
        assert_eq!(layers[0].model, app.chain.ko_model().unwrap());
        assert_eq!(layers[1].style, Style::Swatch(Swatch::Wt));
    }

    fn scene_holds(app: &CompareApp, slot: Slot) -> bool {
        app.scene.holds(&app.chain, &app.look, slot)
    }

    fn scene_holds_scalars(app: &CompareApp) -> bool {
        let Some(scalars) = app.shown().scalars() else {
            return false;
        };
        scene_holds(app, Slot::Scalars(scalars.selection.shown().layer()))
    }

    fn scene_holds_nested_meshes(app: &CompareApp) -> bool {
        scene_holds(app, Slot::Mesh(LayerKey::Union))
    }

    fn scene_holds_strands(app: &CompareApp) -> bool {
        scene_holds(app, Slot::Strands)
    }

    #[test]
    fn scalars_are_uploaded_only_when_the_selection_changes() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, _dir) = compared_spheres("scalar-cache");
        app.look.view = ViewMode::Distance;
        app.sync_gpu(&rs);
        assert!(scene_holds_scalars(&app));
        let version = |a: &CompareApp| a.scene.renderer().unwrap().version();
        let synced = version(&app);
        app.sync_gpu(&rs);
        app.look.distance.other_opacity = 0.5;
        app.sync_gpu(&rs);
        assert_eq!(version(&app), synced, "nothing uploaded again");

        type Change = fn(&mut CompareApp);
        let changes: [(&str, Change); 4] = [
            ("shown surface", |a| a.look.distance.show = Role::Ko),
            ("view", |a| a.look.view = ViewMode::Thickness),
            ("sub-mode", |a| {
                a.look.thickness.mode = ThicknessMode::Difference
            }),
            ("fit", |a| assert!(a.chain.select_fit(FitKind::Scaled))),
        ];
        for (what, change) in changes {
            change(&mut app);
            assert!(!scene_holds_scalars(&app), "{what} must re-upload");
            app.sync_gpu(&rs);
            assert!(scene_holds_scalars(&app), "{what} uploaded");
        }

        compare_again(&mut app);
        assert!(!scene_holds_scalars(&app), "new comparisons");

        app.look.view = ViewMode::Overlay;
        assert!(
            app.shown().scalars().is_none()
                && app.shown().color_bar(&app.units, &app.names).is_none()
        );
    }

    #[test]
    fn thickness_view_shares_one_sequential_range_and_diverges_for_the_difference() {
        let (mut app, _dir) = compared_spheres("thickness-view");
        app.look.view = ViewMode::Thickness;
        let mut ranges = Vec::new();
        for mode in [ThicknessMode::Wt, ThicknessMode::Ko] {
            app.look.thickness.mode = mode;
            let layers = app.shown().layers();
            assert_eq!(layers.len(), 1);
            let want = if mode == ThicknessMode::Wt {
                LayerKey::Wt
            } else {
                LayerKey::Ko
            };
            assert_eq!(layers[0].key, want);
            let (map, min, max, contour) = scalar_parts(layers[0].style);
            assert_eq!(
                (map, min, contour),
                (render::MapKind::Sequential, 0.0, None)
            );
            ranges.push(max);
        }
        assert_eq!(ranges[0], ranges[1], "WT and KO share one range");
        assert!(ranges[0] > 10.0, "{}", ranges[0]);
        let bar = app.shown().color_bar(&app.units, &app.names).unwrap();
        assert!(bar
            .note
            .as_deref()
            .unwrap()
            .starts_with("Median thickness along inward rays"));

        app.look.thickness.mode = ThicknessMode::Difference;
        let layers = app.shown().layers();
        assert_eq!(layers[0].key, LayerKey::Wt);
        let (map, min, max, _) = scalar_parts(layers[0].style);
        assert_eq!(map, render::MapKind::Diverging);
        assert_eq!(min, -max);
    }

    #[test]
    #[ignore = "needs the example STL; run scripts/run-example-tests.sh"]
    fn scalar_views_of_the_example_as_wt_and_ko() {
        let path = example_stl().expect("example STL not found");
        let mut app = CompareApp::default();
        app.open(Role::Wt, path.clone());
        app.open(Role::Ko, path);
        pump_until(&mut app, Duration::from_secs(120), |a| {
            a.chain.results().comparisons.is_some() && settled(a)
        });

        app.look.view = ViewMode::Distance;
        for show in [Role::Wt, Role::Ko] {
            app.look.distance.show = show;
            let extent = app.shown().scalars().unwrap().extent;
            assert!(
                extent < 1e-3,
                "{show:?}: identical surfaces, extent {extent}"
            );
            let (map, min, max, contour) = scalar_parts(app.shown().scalar_style().unwrap());
            assert_eq!(map, render::MapKind::Diverging);
            assert_eq!(contour, None, "{show:?}: no contour stripes");
            assert_eq!((min, max), colormap::safe_range(-extent, extent));
            assert!(max > min, "{show:?}: a non-zero span");
            let bar = app.shown().color_bar(&app.units, &app.names).unwrap();
            eprintln!(
                "distance on {show:?}: [{}, {}] {}",
                bar.min, bar.max, bar.units
            );
        }

        app.look.view = ViewMode::Thickness;
        for mode in [ThicknessMode::Wt, ThicknessMode::Ko] {
            app.look.thickness.mode = mode;
            let (map, min, max, contour) = scalar_parts(app.shown().scalar_style().unwrap());
            eprintln!("thickness {mode:?}: [{min}, {max}]");
            assert_eq!(
                (map, min, contour),
                (render::MapKind::Sequential, 0.0, None)
            );
            assert!((20.0..=150.0).contains(&max), "shared range max {max}");
        }
        app.look.thickness.mode = ThicknessMode::Difference;
        let (map, min, max, _) = scalar_parts(app.shown().scalar_style().unwrap());
        assert_eq!(map, render::MapKind::Diverging);
        assert!(max > 0.0 && min == -max && max < 1e-3, "[{min}, {max}]");
    }

    fn reload(app: &mut CompareApp, role: Role) {
        let path = app.chain.object(role).unwrap().path.clone();
        app.open(role, path);
        app.chain.run_started();
        app.pump();
    }

    fn nested_ready(app: &CompareApp) -> bool {
        app.chain.results().nested.is_some() && settled(app)
    }

    #[test]
    fn the_pump_that_applies_a_comparison_starts_the_nested_build_at_its_sizes() {
        let (mut app, _dir) = nested_pair("pump-applies-then-starts", Vec3::X, 22.0);
        app.chain.set_debounce(Duration::ZERO);
        let built_at = |app: &CompareApp| app.chain.results().nested.map(|n| n.glyphs.spacing);
        assert_eq!(built_at(&app), app.size(SizeOption::GlyphSpacing));
        type Edit = Box<dyn Fn(&mut CompareApp)>;
        let edits: [(&str, Edit); 2] = [
            (
                "a nudge",
                Box::new(|a| {
                    let nudge = Nudge {
                        shift: [1.0, 0.0, 0.0],
                        ..Nudge::default()
                    };
                    a.set_nudge(FitKind::Rigid, nudge);
                }),
            ),
            (
                "a coarser voxel",
                Box::new(|a| {
                    let coarser = 1.2 * a.chain.current_voxel().unwrap();
                    set_voxel_accepted(a, coarser);
                }),
            ),
        ];
        for (what, edit) in edits {
            let before = Arc::clone(app.chain.results().comparisons.unwrap());
            edit(&mut app);
            let mut pumps = 0;
            while app
                .chain
                .results()
                .comparisons
                .is_some_and(|now| Arc::ptr_eq(now, &before))
            {
                pumps += 1;
                assert!(pumps < 1000, "{what}: never compared again");
                app.chain.run_started();
                app.pump();
            }
            assert!(
                app.chain.busy().contains(&JobKind::Nested),
                "{what}: the nested build starts in the pump that applies the comparison"
            );
            pump_until(&mut app, Duration::from_secs(60), nested_ready);
            assert_eq!(
                built_at(&app),
                app.size(SizeOption::GlyphSpacing),
                "{what}: built at the glyph spacing of the comparison it is built on"
            );
        }
    }

    fn repaint_asked_by_logic(app: &mut CompareApp, ctx: &egui::Context) -> Duration {
        use eframe::App as _;
        let mut frame = eframe::Frame::_new_kittest();
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.logic(ui.ctx(), &mut frame);
        });
        out.viewport_output[&egui::ViewportId::ROOT].repaint_delay
    }

    #[test]
    fn an_edit_waiting_out_its_debounce_asks_for_frames_until_it_is_done() {
        let (mut app, _dir) = nested_pair("debounce-frames", Vec3::new(1.0, 0.0, 0.0), 22.0);
        let delay = Duration::from_millis(300);
        app.chain.set_debounce(delay);
        app.settings_debounce = Debounce::new(delay);
        let ctx = egui::Context::default();
        for _ in 0..3 {
            repaint_asked_by_logic(&mut app, &ctx);
        }
        assert_eq!(
            repaint_asked_by_logic(&mut app, &ctx),
            Duration::MAX,
            "nothing waits, so no frame is asked for"
        );
        type Edit = Box<dyn Fn(&mut CompareApp)>;
        type Waiting = Box<dyn Fn(&CompareApp) -> bool>;
        let edits: [(&str, Edit, Waiting); 3] = [
            (
                "a nudge",
                Box::new(|a| {
                    let nudge = Nudge {
                        shift: [1.0, 0.0, 0.0],
                        ..Nudge::default()
                    };
                    a.set_nudge(FitKind::Rigid, nudge);
                }),
                Box::new(|a| a.chain.recompare_pending()),
            ),
            (
                "a glyph spacing",
                Box::new(|a| {
                    let spacing = a.size(SizeOption::GlyphSpacing).unwrap();
                    a.look.sizes.glyph_spacing = AutoOr::Set(2.0 * spacing);
                    a.request_nested_rebuild();
                }),
                Box::new(|a| !a.chain.busy().contains(&JobKind::Nested)),
            ),
            (
                "a setting",
                Box::new(|a| a.look.show_gizmo = !a.look.show_gizmo),
                Box::new(|a| a.settings() != a.settings_seen || a.settings_debounce.pending()),
            ),
        ];
        for (what, edit, waiting) in edits {
            edit(&mut app);
            let mut frames = 0;
            loop {
                let asked = repaint_asked_by_logic(&mut app, &ctx);
                if !waiting(&app) {
                    break;
                }
                assert!(
                    asked > Duration::ZERO && asked <= delay,
                    "{what}: asked for a frame in {asked:?}"
                );
                std::thread::sleep(asked);
                frames += 1;
                assert!(frames < 20, "{what}: still waiting after {frames} frames");
            }
            pump_until(&mut app, Duration::from_secs(60), nested_ready);
            assert_eq!(
                repaint_asked_by_logic(&mut app, &ctx),
                Duration::MAX,
                "{what}: done, so no frame is asked for"
            );
        }
    }

    #[test]
    fn glyph_spacing_reruns_only_nested_after_the_debounce() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, _dir) = compared_spheres("nested-spacing");
        app.look.view = ViewMode::Nested;
        pump_until(&mut app, Duration::from_secs(60), nested_ready);
        let comparisons = app.chain.results().comparisons.cloned().unwrap();
        let glyphs = app
            .chain
            .results()
            .nested
            .unwrap()
            .glyphs
            .strands
            .lines
            .len();
        let spacing = app.size(SizeOption::GlyphSpacing).unwrap();
        assert!(glyphs > 0);

        app.request_nested_rebuild();
        app.look.sizes.glyph_spacing = AutoOr::Set(3.0 * spacing);
        app.pump();
        assert!(app.chain.busy().is_empty() && app.chain.settling());

        app.sync_gpu(&rs);
        assert!(scene_holds_nested_meshes(&app) && scene_holds_strands(&app));

        app.chain.set_debounce(Duration::ZERO);
        app.request_nested_rebuild();
        app.pump();
        assert_eq!(app.chain.busy(), vec![JobKind::Nested]);
        assert!(app.chain.results().nested.is_some());
        pump_until(&mut app, Duration::from_secs(60), settled);
        assert!(Arc::ptr_eq(
            app.chain.results().comparisons.unwrap(),
            &comparisons
        ));
        let fewer = app
            .chain
            .results()
            .nested
            .unwrap()
            .glyphs
            .strands
            .lines
            .len();
        assert!(fewer < glyphs, "{fewer} glyphs at 3× spacing vs {glyphs}");
        assert!(
            scene_holds_nested_meshes(&app),
            "the meshes must not be uploaded again"
        );
        assert!(
            !scene_holds_strands(&app),
            "the new glyphs must be uploaded"
        );
        app.sync_gpu(&rs);
        assert!(scene_holds_nested_meshes(&app) && scene_holds_strands(&app));

        assert!(app.chain.select_fit(FitKind::Scaled));
        app.pump();
        pump_until(&mut app, Duration::from_secs(60), nested_ready);
        assert_eq!(app.chain.results().nested.unwrap().fit, FitKind::Scaled);
        assert!(!scene_holds_nested_meshes(&app) && !scene_holds_strands(&app));
    }

    #[test]
    fn nested_view_layers_defaults_and_notice() {
        let (mut app, _dir) = compared_spheres("nested-layers");
        app.look.view = ViewMode::Nested;
        app.pump();
        assert_eq!(app.shown().layers()[0].key, LayerKey::Wt);
        assert!(draws_no_lines(&app));
        assert_eq!(
            app.nested_notice(),
            Some(Status::Progress("Building nested surfaces…".into()))
        );
        pump_until(&mut app, Duration::from_secs(60), nested_ready);

        assert_eq!(app.look.nested, NestedLook::default());
        assert_eq!(
            app.shown().layers(),
            [LayerDraw {
                key: LayerKey::Union,
                model: Mat4::IDENTITY,
                style: Style::Owner { outline: true },
                opacity: 1.0,
            }]
        );
        assert_eq!(
            app.strand_draw(),
            StrandDraw {
                width_px: 2.0,
                on_top: true,
                show_strands: true,
                show_crosses: true,
            }
        );
        assert!(!app.no_overlap() && app.nested_notice().is_none());

        app.look.view = ViewMode::Overlay;
        assert!(draws_no_lines(&app));

        let active = app.chain.active();
        let apart = Nudge {
            shift: [60.0, 0.0, 0.0],
            ..Nudge::default()
        };
        app.set_nudge(active, apart);
        settle_recompute(&mut app);
        app.look.view = ViewMode::Nested;
        pump_until(&mut app, Duration::from_secs(60), nested_ready);
        assert!(app.no_overlap());
        assert_eq!(
            app.nested_notice().map(|n| n.text()).as_deref(),
            Some("Warning: No overlap at this alignment")
        );
        app.look.view = ViewMode::Overlay;
        assert!(!app.no_overlap(), "only the nested view says so");
    }

    #[test]
    fn export_requests_wait_for_settled_results_and_describe_the_run() {
        let (mut app, _dir) = compared_spheres("export-req");
        app.request_recompare();
        assert!(app.results_stale());
        assert!(app.csv_request().is_none() && app.stl_request().is_none());
        settle_recompute(&mut app);
        assert!(!app.results_stale());

        app.units = "nm".to_string();
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let state = ExportState {
            now,
            ..app.export_state(None)
        };
        let csv = state.csv().expect("results are ready");
        assert_eq!(csv.header.timestamp_utc, "2023-11-14T22:13:20Z");
        assert_eq!(csv.header.active_fit, FitKind::Rigid);
        assert_eq!(csv.header.nudged, PerFit::from([false; 3]));
        assert_eq!(csv.header.units, "nm");
        assert_eq!(
            csv.header.voxel,
            app.chain.results().comparisons.unwrap().key.voxel
        );
        assert_eq!(csv.header.version, env!("CARGO_PKG_VERSION"));
        assert!(
            csv.header.wt_path.ends_with("a.stl"),
            "{}",
            csv.header.wt_path
        );
        assert!(
            csv.header.ko_path.ends_with("b.stl"),
            "{}",
            csv.header.ko_path
        );
        assert_eq!(csv.rows, app.chain.results().comparisons.unwrap().rows);

        assert!(app.chain.select_fit(FitKind::Scaled));
        let csv = app.csv_request().expect("results are ready");
        assert_eq!(csv.header.active_fit, FitKind::Scaled);
        assert_eq!(csv.header.nudged, PerFit::from([false; 3]));

        app.open(Role::Ko, PathBuf::from("/definitely/not/there.stl"));
        assert!(app.results_stale());
        assert!(app.csv_request().is_none());
    }

    #[test]
    fn csv_nudge_line_describes_both_columns() {
        let (mut app, _dir) = compared_spheres("csv-nudged");
        assert!(app.chain.select_fit(FitKind::Scaled));
        let first = app.chain.results().comparisons.cloned().unwrap();
        app.set_nudge(
            FitKind::Scaled,
            Nudge {
                shift: [2.0, 0.0, 0.0],
                ..Nudge::default()
            },
        );
        app.chain.set_debounce(Duration::ZERO);
        app.request_recompare();
        pump_until(&mut app, Duration::from_secs(60), |x| {
            settled(x)
                && x.chain
                    .results()
                    .comparisons
                    .is_some_and(|c| !Arc::ptr_eq(c, &first))
        });
        assert!(app.chain.select_fit(FitKind::Rigid));
        let csv = app.csv_request().expect("results are ready");
        assert_eq!(csv.header.active_fit, FitKind::Rigid);
        assert_eq!(csv.header.nudged, PerFit::from([false, true, false]));
        let text = crate::metrics::to_csv(&csv.rows, &csv.header);
        assert!(
            text.contains("# nudge applied: rigid no, scaled yes, as exported no\n"),
            "{text}"
        );

        app.set_nudge(FitKind::Scaled, Nudge::default());
        assert!(app.csv_request().is_none(), "the numbers are out of date");
        settle_recompute(&mut app);
        assert_eq!(
            app.csv_request().unwrap().header.nudged,
            PerFit::from([false; 3])
        );
    }

    #[test]
    fn the_meshes_saved_are_the_same_whether_the_view_built_or_smoothed_them() {
        let (mut app, dir) = compared_spheres("export-stl");
        let ctx = egui::Context::default();
        let save_meshes = |app: &mut CompareApp, base: PathBuf| {
            app.dialogs = FileDialogs::Answer(Some(base.clone()));
            app.save(ExportKind::Stl, &ctx, None);
            pump_until(app, Duration::from_secs(60), |a| !a.exports.any_busy());
            let status = &app.exports.status;
            assert!(matches!(status, Some(Outcome::Saved { .. })), "{status:?}");
            export::stl_paths(&base, FitKind::Rigid).map(|p| std::fs::read(p).unwrap())
        };
        assert!(
            app.chain.results().nested.is_none(),
            "the overlay builds no nested surfaces"
        );
        let built_to_save = save_meshes(&mut app, dir.join("overlay"));

        app.look.view = ViewMode::Nested;
        pump_until(&mut app, Duration::from_secs(60), nested_ready);
        let shown = save_meshes(&mut app, dir.join("nested"));
        assert!(
            built_to_save == shown,
            "the same three meshes, byte for byte"
        );
        app.look.smooth_surfaces = true;
        pump_until(&mut app, Duration::from_secs(60), |a| {
            settled(a)
                && a.shown()
                    .mesh(LayerKey::Union)
                    .is_some_and(|shown| shown.smoothed)
        });
        let smoothed = save_meshes(&mut app, dir.join("smoothed"));
        assert!(
            built_to_save == smoothed,
            "smoothing is for the screen only"
        );
        assert_eq!(
            app.stl_request().expect("ready").total_pose,
            app.chain.total_pose(FitKind::Rigid).unwrap()
        );
    }

    #[test]
    fn a_save_says_what_it_saved_why_it_failed_and_nothing_when_cancelled() {
        let (mut app, dir) = compared_spheres("export-outcomes");
        let ctx = egui::Context::default();
        let save_numbers = |app: &mut CompareApp, answer: Option<PathBuf>| {
            app.dialogs = FileDialogs::Answer(answer);
            app.save(ExportKind::Csv, &ctx, None);
            pump_until(app, Duration::from_secs(30), |a| !a.exports.any_busy());
            app.exports.status.clone()
        };
        let path = dir.join("numbers.csv");
        assert_eq!(
            save_numbers(&mut app, Some(path.clone())),
            Some(Outcome::Saved {
                message: format!("Saved numbers.csv in {}", export::folder_label(&dir)),
                folder: dir.to_path_buf(),
            })
        );
        assert!(path.is_file());

        let missing = dir.join("no such folder").join("numbers.csv");
        let failed = save_numbers(&mut app, Some(missing));
        let Some(Outcome::Failed(error)) = &failed else {
            panic!("expected an error, got {failed:?}");
        };
        assert_eq!(
            error,
            &format!(
                "numbers.csv was not saved: {} is no longer there. Save it in another folder.",
                export::folder_label(&dir.join("no such folder"))
            ),
            "what failed and what to try, without the system's error code"
        );

        assert_eq!(
            save_numbers(&mut app, None),
            None,
            "cancelled, it says nothing"
        );
    }

    #[test]
    fn total_pose_is_auto_then_nudge_about_the_aligned_centroid() {
        let auto = Similarity::from_axis_angle(
            DVec3::new(1.0, 2.0, 3.0),
            0.7,
            DVec3::new(5.0, -3.0, 2.0),
            1.3,
        );
        let ko_centroid = DVec3::new(10.0, 20.0, 30.0);
        let nudge = Nudge {
            rot_deg: [0.0, 0.0, 90.0],
            shift: [0.0; 3],
        };
        let total = total_pose(&auto, &nudge, ko_centroid);
        assert!((total.apply_f64(ko_centroid) - auto.apply_f64(ko_centroid)).length() < 1e-9);
        let pivot = auto.apply_f64(ko_centroid);
        let q = DVec3::new(1.0, 2.0, 3.0);
        let before = auto.apply_f64(q) - pivot;
        let after = total.apply_f64(q) - pivot;
        assert!((after - DVec3::new(-before.y, before.x, before.z)).length() < 1e-9);
        let shifted = total_pose(
            &auto,
            &Nudge {
                shift: [1.0, 2.0, 3.0],
                ..Nudge::default()
            },
            ko_centroid,
        );
        assert!(
            (shifted.apply_f64(q) - auto.apply_f64(q) - DVec3::new(1.0, 2.0, 3.0)).length() < 1e-9
        );
        assert_eq!(total_pose(&auto, &Nudge::default(), ko_centroid), auto);
        assert!(!is_nudged(&Nudge::default()) && is_nudged(&nudge));
    }

    #[test]
    fn captions_name_what_is_coloured_and_the_fit() {
        let (mut app, _dir) = compared_spheres("captions");
        assert_eq!(
            app.caption().as_deref(),
            Some("Overlay — Surface 1 and Surface 2 · Rigid fit")
        );

        app.look.view = ViewMode::Distance;
        assert_eq!(
            app.caption().as_deref(),
            Some("Distance — Surface 1 to Surface 2 · Rigid fit")
        );
        app.look.distance.show = Role::Ko;
        assert_eq!(
            app.caption().as_deref(),
            Some("Distance — Surface 2 to Surface 1 · Rigid fit")
        );

        assert!(app.chain.select_fit(FitKind::Scaled));
        app.set_nudge(
            FitKind::Scaled,
            Nudge {
                shift: [1.0, 0.0, 0.0],
                ..Nudge::default()
            },
        );
        let scale = app.chain.total_pose(FitKind::Scaled).unwrap().scale;
        assert!(
            (scale - 1.0).abs() > 0.01,
            "spheres of radius 20 and 22: {scale}"
        );
        assert_eq!(
            app.caption().unwrap(),
            format!("Distance — Surface 2 to Surface 1 · Scaled fit ×{scale:.4} (nudged)")
        );

        app.look.view = ViewMode::Thickness;
        app.look.thickness.mode = ThicknessMode::Ko;
        assert!(app
            .caption()
            .unwrap()
            .starts_with("Thickness — Surface 2 · Scaled fit ×"));
        app.look.thickness.mode = ThicknessMode::Difference;
        assert!(app
            .caption()
            .unwrap()
            .starts_with("Thickness — Surface 1 − Surface 2 · Scaled fit"));

        assert!(app.chain.select_fit(FitKind::Rigid));
        app.look.view = ViewMode::Nested;
        assert_eq!(
            app.caption().as_deref(),
            Some("Overlay — Surface 1 and Surface 2 · Rigid fit")
        );
        pump_until(&mut app, Duration::from_secs(60), nested_ready);
        let voxel = notation::quantity(
            Some(f64::from(
                app.chain.results().comparisons.unwrap().key.voxel,
            )),
            Measure::new(Unit::Length, &app.units),
        );
        assert_eq!(
            app.caption(),
            Some(format!(
                "Nested — Surface 1 and Surface 2 · Rigid fit · voxel size {voxel}"
            )),
            "the picture is built on the grid, so it says how coarse the grid is"
        );
    }

    #[test]
    fn the_view_says_when_it_is_out_of_date() {
        let (mut app, _dir) = compared_spheres("stale-note");
        let note = |app: &CompareApp| app.stale_note().map(|n| n.text());
        assert_eq!(note(&app), None);
        app.request_recompare();
        assert_eq!(note(&app).as_deref(), Some("updating…"));
        let voxel = app.chain.current_voxel().unwrap();
        compare_at(&mut app, 0.9 * voxel);
        app.pump();
        assert!(!app.chain.recompare_pending());
        assert_eq!(note(&app).as_deref(), Some("updating…"), "a job is running");
        pump_until(&mut app, Duration::from_secs(60), settled);
        assert_eq!(note(&app), None);
        fail_the_comparison(&mut app);
        let error = app.chain.results().compare_error.unwrap().to_string();
        assert!(error.contains("use a voxel size of at least"), "{error}");
        assert_eq!(
            note(&app).as_deref(),
            Some("Error: the last compare failed, so this view is out of date. Details under Numbers.")
        );
        app.show_numbers = false;
        assert_eq!(
            note(&app),
            Some(format!(
                "Error: the last compare failed, so this view is out of date. {error}"
            )),
            "with Numbers hidden, the view carries the message and its next step"
        );
    }

    #[test]
    fn a_screenshot_syncs_the_gpu_first_and_carries_the_caption() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, _dir) = compared_spheres("screenshot-sync");
        app.look.export_size = ExportSize::MatchView;
        app.look.view = ViewMode::Distance;
        app.view_px = [64, 48];
        assert!(app.scene.renderer().is_none(), "nothing synced yet");
        let shot = app.screenshot_request(&rs).expect("rendered");
        assert_eq!(shot.image.dimensions(), (128, 96));
        assert!(
            scene_holds_scalars(&app),
            "the scalars reached the GPU before the render"
        );
        assert_eq!(Some(shot.annotations.caption.clone()), app.caption());
        assert!(
            shot.annotations
                .caption
                .starts_with("Distance — Surface 1 to Surface 2"),
            "{}",
            shot.annotations.caption
        );
        assert!(shot.annotations.bar.is_some());
    }

    #[test]
    fn a_long_name_loses_its_middle_and_keeps_both_ends() {
        let name = "8_AutoF_Topro_NeurF_0point8_filtered.ome_object-7836.stl";
        let fits = |s: &str| s.chars().count() <= 24;
        let short = elide_middle(name, fits);
        assert!(fits(&short) && short.chars().count() >= 23, "{short}");
        assert!(short.starts_with("8_AutoF_Top"), "{short}");
        assert!(short.ends_with("7836.stl"), "{short}");
        assert!(short.contains('…'), "{short}");
        assert_eq!(
            elide_middle("ko.stl", fits),
            "ko.stl",
            "a name that fits stays whole"
        );
    }

    #[test]
    fn metric_labels_say_what_each_number_includes() {
        for condition in ["automatic fit", "all pairs", "best 90 %", "no ICP"] {
            assert!(
                ICP_RMS_NOTE.contains(condition),
                "{condition}: {ICP_RMS_NOTE}"
            );
        }
        assert_eq!(
            comparison_label("volume_ratio_s2_s1").map(|(label, _)| label),
            Some("Volume ratio {2} / {1} (after fit scale)")
        );
    }

    #[test]
    fn winning_start_labels() {
        assert_eq!(candidate_label(StartCandidate::AsImaged), "as imaged");
        assert_eq!(
            candidate_label(StartCandidate::PrincipalAxes(1)),
            "principal axes #1"
        );
        assert_eq!(
            candidate_label(StartCandidate::PrincipalAxes(4)),
            "principal axes #4"
        );
        assert_eq!(candidate_label(StartCandidate::Refined), "refined");
        assert_eq!(candidate_label(StartCandidate::AsExported), "as exported");
    }

    #[test]
    fn missing_numbers_read_na_with_the_reason() {
        let reason = Some("Grid would have 9 cells");
        assert_eq!(
            number_cell(Some(0.5), Unit::Ratio, reason),
            ("0.5000".to_string(), None)
        );
        assert_eq!(
            number_cell(None, Unit::Ratio, reason),
            (
                "n/a".to_string(),
                Some("Not available: Grid would have 9 cells".to_string())
            )
        );
        let (text, hover) = number_cell(None, Unit::Length, None);
        assert_eq!(text, "n/a");
        assert!(hover.is_some_and(|h| !h.is_empty()));
    }

    #[test]
    fn an_object_number_comes_from_any_fit_column_that_has_it() {
        let text = |values: [Option<f64>; 3], unit| {
            let row = MetricRow {
                name: "s2_thickness_mean",
                values: values.into(),
                unit,
            };
            notation::quantity(fit_independent_value(&row), Measure::new(unit, "µm"))
        };
        assert_eq!(text([None, Some(2.0), Some(2.0)], Unit::Length), "2.000 µm");
        assert_eq!(text([None; 3], Unit::Length), "n/a");
        assert_eq!(text([None; 3], Unit::Volume), "n/a");
    }

    #[test]
    #[ignore = "needs the example STL; run scripts/run-example-tests.sh"]
    fn headless_example_as_wt_and_ko() {
        let path = example_stl().expect("example STL not found");
        let mut app = CompareApp::default();
        app.open(Role::Wt, path.clone());
        app.open(Role::Ko, path);
        let start = Instant::now();
        pump_until(&mut app, Duration::from_secs(60), |a| {
            a.chain.results().comparisons.is_some()
                || a.chain.results().compare_error.is_some()
                || a.chain.results().file_errors.iter().any(Option::is_some)
        });
        assert!(
            app.chain.results().compare_error.is_none(),
            "{:?}",
            app.chain.results().compare_error
        );
        assert!(app.chain.results().file_errors.iter().all(Option::is_none));
        eprintln!("comparisons ready after {:.1?}", start.elapsed());
        let dice = row(&app, "dice");
        assert!(
            dice.values[FitKind::Rigid].unwrap() > 0.999,
            "rigid dice {}",
            dice.values[FitKind::Rigid].unwrap()
        );
        let scale = row(&app, "fit_scale");
        assert!(
            (scale.values[FitKind::Rigid].unwrap() - 1.0).abs() < 1e-12,
            "rigid scale {}",
            scale.values[FitKind::Rigid].unwrap()
        );
    }
    #[test]
    #[ignore = "needs the example STL; run scripts/run-example-tests.sh"]
    fn export_round_trip_of_the_example() {
        let path = example_stl().expect("example STL not found");
        let mut app = CompareApp::default();
        app.open(Role::Wt, path.clone());
        app.open(Role::Ko, path);
        pump_until(&mut app, Duration::from_secs(300), |a| {
            a.chain.results().comparisons.is_some() || a.chain.results().compare_error.is_some()
        });
        app.look.view = ViewMode::Nested;
        pump_until(&mut app, Duration::from_secs(300), |a| {
            (a.chain.results().comparisons.is_some()
                && settled(a)
                && a.chain.results().nested.is_some())
                || a.chain.results().compare_error.is_some()
        });
        assert!(
            app.chain.results().compare_error.is_none(),
            "{:?}",
            app.chain.results().compare_error
        );
        assert_eq!(app.chain.active(), FitKind::Rigid);

        let dir = TempDir::new("export-round-trip");
        let base = dir.join("compare_example_vs_example");
        let csv_path = dir.join("compare_example_vs_example.csv");
        app.csv_request().expect("csv").write(&csv_path).unwrap();
        let message = app.stl_request().expect("stl").write(&base).unwrap();
        eprintln!("{message}");

        let csv = std::fs::read_to_string(&csv_path).unwrap();
        assert!(csv.starts_with("# phenomesh "), "{csv}");
        assert!(csv.contains("# active fit: Rigid"), "{csv}");

        let paths = export::stl_paths(&base, FitKind::Rigid);
        assert!(paths[0].ends_with("compare_example_vs_example_s2_aligned_rigid.stl"));
        assert!(paths.iter().all(|p| p.is_file()), "{message}");

        let mut again = CompareApp::default();
        again.open(Role::Wt, example_stl().unwrap());
        again.open(Role::Ko, paths[0].clone());
        pump_until(&mut again, Duration::from_secs(300), |a| {
            (a.chain.results().comparisons.is_some() && settled(a))
                || a.chain.results().compare_error.is_some()
        });
        assert!(
            again.chain.results().compare_error.is_none(),
            "{:?}",
            again.chain.results().compare_error
        );
        let dice = row(&again, "dice").values[FitKind::Rigid].unwrap();
        let angle = row(&again, "fit_rotation_deg").values[FitKind::Rigid].unwrap();
        eprintln!("round trip: rigid Dice {dice:.6}, rotation {angle:.5}°");
        assert!(dice > 0.999, "Dice {dice}");
        assert!(angle < 0.01, "rotation {angle}°");
    }

    fn peak_rss_mib() -> f64 {
        std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| {
                let line = s.lines().find(|l| l.starts_with("VmHWM:"))?.to_string();
                line.split_whitespace().nth(1)?.parse::<f64>().ok()
            })
            .map_or(f64::NAN, |kib| kib / 1024.0)
    }

    #[test]
    #[ignore = "needs the example STL; run scripts/run-example-tests.sh"]
    fn steady_nudging_of_the_example_runs_one_job_per_kind() {
        let path = example_stl().expect("example STL not found");
        let mut app = CompareApp::default();
        app.open(Role::Wt, path.clone());
        app.open(Role::Ko, path);
        pump_until(&mut app, Duration::from_secs(300), |a| {
            (a.chain.results().comparisons.is_some() && settled(a))
                || a.chain.results().compare_error.is_some()
        });
        assert!(
            app.chain.results().compare_error.is_none(),
            "{:?}",
            app.chain.results().compare_error
        );
        let loaded = peak_rss_mib();

        let kinds = [JobKind::Align, JobKind::Compare, JobKind::Nested];
        let mut most = [0usize; 3];
        let mut pump_for =
            |app: &mut CompareApp, limit: Duration, done: &dyn Fn(&CompareApp) -> bool| {
                let start = Instant::now();
                while !done(app) && start.elapsed() < limit {
                    app.pump();
                    for (m, k) in most.iter_mut().zip(kinds) {
                        *m = (*m).max(app.chain.running(k));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            };

        let default = app.chain.wt_default_voxel().unwrap();
        set_voxel_accepted(&mut app, 0.5 * default);
        app.chain.set_debounce(Duration::ZERO);
        app.request_recompare();
        app.look.view = ViewMode::Nested;
        let start = Instant::now();
        pump_for(&mut app, Duration::from_secs(300), &|a| {
            a.chain
                .results()
                .comparisons
                .is_some_and(|c| c.key.voxel < default)
                && nested_ready(a)
        });
        assert!(nested_ready(&app), "first fine build");
        let first = (start.elapsed(), peak_rss_mib());

        for i in 1..=10 {
            app.set_nudge(
                FitKind::Rigid,
                Nudge {
                    shift: [i as f32 * 3.0, 0.0, 0.0],
                    ..Nudge::default()
                },
            );
            pump_for(&mut app, Duration::from_millis(250), &|_| false);
        }
        pump_for(&mut app, Duration::from_secs(300), &nested_ready);
        assert!(nested_ready(&app));
        let nudged = peak_rss_mib();

        // A Nested build superseded while it extracts the surfaces (150 ms in) stops at the next
        // check; one superseded during the intersection's BVH build (1 s in), the one stage a
        // library call keeps uninterruptible, stops when that stage ends.
        let mut cancels = Vec::new();
        for (fit, after) in [
            (FitKind::Scaled, Duration::from_millis(150)),
            (FitKind::Rigid, Duration::from_millis(1000)),
        ] {
            assert!(app.chain.select_fit(fit));
            pump_for(&mut app, after, &|_| false);
            assert_eq!(
                app.chain.running(JobKind::Nested),
                1,
                "{fit:?} build running"
            );
            app.chain.supersede(JobKind::Nested);
            let cancel_start = Instant::now();
            pump_for(&mut app, Duration::from_secs(60), &|a| {
                a.chain.running(JobKind::Nested) == 0
            });
            cancels.push(cancel_start.elapsed());
        }

        eprintln!(
            "peak RSS: loaded {loaded:.0} MiB, after the first 0.5x build {:.0} MiB ({:.1?}), \
             after 10 nudges {nudged:.0} MiB; superseded Nested stopped after {:.0?} (150 ms in) \
             and {:.0?} (1 s in); most running at once [Align, Compare, Nested] = {most:?}",
            first.1, first.0, cancels[0], cancels[1]
        );
        assert!(
            most.iter().all(|&m| m <= 1),
            "never two of a kind: {most:?}"
        );
        assert!(cancels[0] < Duration::from_millis(500), "{cancels:?}");
        assert!(cancels[1] < Duration::from_secs(3), "{cancels:?}");
        assert!(nudged < 6144.0, "peak {nudged:.0} MiB");
    }

    #[test]
    fn the_region_picker_names_its_file_and_each_region_with_its_size() {
        let region = ObjRegion {
            name: "second_—_part".into(),
            mesh: tetra(Vec3::splat(50.0), 12.0),
        };
        assert_eq!(
            region_row(&region, Vec3::splat(12.0), "µm"),
            [
                "second — part".to_string(),
                "4 triangles".to_string(),
                "12.00 × 12.00 × 12.00 µm".to_string()
            ]
        );
        assert_eq!(
            region_picker_title(Path::new("/data/two.obj")),
            "Choose a region — two.obj"
        );
    }

    #[test]
    fn the_overlap_note_names_the_voxel_of_the_numbers() {
        assert_eq!(
            overlap_note(0.5, "µm"),
            "Dice and Jaccard on a 0.5000 µm voxel grid. Thin sheets: small offsets push both \
             toward 0."
        );
    }

    #[test]
    fn the_csv_names_each_object_s_file_region_and_scene() {
        let root = TempDir::new("csv-scenes");
        let obj_in = |atlas: &str| {
            let dir = root.join(atlas);
            std::fs::create_dir_all(&dir).unwrap();
            write_scene(&dir, atlas);
            write_pleiad_obj(
                &dir,
                "animal.obj",
                &[("fiber_tracts", sphere_mesh(Vec3::ZERO, 20.0))],
            )
        };
        let mut app = stepped_app();
        app.open(Role::Wt, obj_in("a"));
        app.open(Role::Ko, obj_in("b"));
        pump_until(&mut app, Duration::from_secs(60), compared_and_settled);
        let csv = app.csv_request().expect("csv ready").header;
        assert!(
            csv.wt_path.ends_with("a/animal.obj (region fiber tracts)"),
            "{}",
            csv.wt_path
        );
        assert!(csv.ko_path.ends_with("b/animal.obj (region fiber tracts)"));
        assert_eq!(
            csv.wt_scene.as_deref(),
            Some("atlas a, nodes 8, 997, sample /data/a")
        );
        assert_eq!(
            csv.ko_scene.as_deref(),
            Some("atlas b, nodes 8, 997, sample /data/b")
        );

        let stl = write_sphere(&root, "plain.stl", Vec3::ZERO, 20.0);
        app.open(Role::Ko, stl.clone());
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.chain.object(Role::Ko).is_some_and(|k| k.path == stl) && compared_and_settled(x)
        });
        let csv = app.csv_request().expect("csv ready").header;
        assert_eq!(csv.ko_path, stl.display().to_string());
        assert!(csv.ko_scene.is_none());
    }

    #[test]
    fn the_csv_says_why_a_fit_is_not_available() {
        let dir = TempDir::new("csv-unavailable");
        let (wt, ko) = (dir.join("wt.stl"), dir.join("ko.stl"));
        write_stl_binary(&wt, &crate::test_support::cube(Vec3::ZERO, 20.0)).unwrap();
        write_stl_binary(&ko, &crate::test_support::cube(Vec3::splat(1e6), 20.0)).unwrap();
        let mut app = stepped_app();
        app.open(Role::Wt, wt);
        app.open(Role::Ko, ko);
        pump_until(&mut app, Duration::from_secs(60), compared_and_settled);
        let reason = app.chain.fit_unavailable(FitKind::AsExported).unwrap();
        let csv = app.csv_request().expect("results are ready");
        assert_eq!(csv.header.unavailable[FitKind::Rigid], None);
        assert_eq!(csv.header.unavailable[FitKind::Scaled], None);
        assert_eq!(
            csv.header.unavailable[FitKind::AsExported].as_deref(),
            Some(reason)
        );
        let text = crate::metrics::to_csv(&csv.rows, &csv.header);
        assert!(text.contains("# as exported: not available:"), "{text}");
    }

    #[test]
    fn as_exported_saves_ko_where_its_file_has_it() {
        let dir = TempDir::new("stl-as-exported");
        let mut app = stepped_app();
        app.open(Role::Wt, write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0));
        app.open(Role::Ko, write_sphere(&dir, "b.stl", Vec3::X * 5.0, 20.0));
        pump_until(&mut app, Duration::from_secs(60), compared_and_settled);
        assert!(app.chain.select_fit(FitKind::AsExported));
        assert_eq!(
            app.caption().as_deref(),
            Some("Overlay — Surface 1 and Surface 2 · As exported fit")
        );
        let stl = app.stl_request().expect("as exported exports");
        assert_eq!(stl.fit, FitKind::AsExported);
        assert_eq!(stl.total_pose, Similarity::IDENTITY);
    }

    #[test]
    fn grid_failures_advise_a_voxel_only_for_the_active_fit() {
        let too_large = CompareError::Grid(GridError::TooLarge {
            cells: 12_345,
            min_voxel: 7.5,
        });
        assert_eq!(
            describe_error(&too_large),
            "Grid would have 12345 cells; use a voxel size of at least 7.5"
        );
        assert_eq!(
            describe_inactive_fit_error(&too_large),
            "the files' own coordinates are too far apart for one grid (12345 cells)"
        );
        let empty = CompareError::Grid(GridError::Empty);
        let invalid = CompareError::Grid(GridError::InvalidVoxel { min_voxel: 1.0 });
        let other = CompareError::Index(anyhow::anyhow!("something else"));
        for e in [&empty, &invalid, &other] {
            assert_eq!(describe_inactive_fit_error(e), describe_error(e));
        }
    }

    fn sphere_mesh(center: Vec3, r: f32) -> crate::mesh::Mesh {
        uv_sphere(center, r, 24, 48)
    }

    fn pair_with_two_region_wt(dir: &std::path::Path) -> CompareApp {
        let obj = write_pleiad_obj(
            dir,
            "regions.obj",
            &[
                ("small", sphere_mesh(Vec3::ZERO, 20.0)),
                ("large", sphere_mesh(Vec3::new(200.0, 0.0, 0.0), 24.0)),
            ],
        );
        let ko = write_sphere(dir, "ko.stl", Vec3::ZERO, 20.0);
        let mut app = stepped_app();
        app.open(Role::Wt, obj);
        app.open(Role::Ko, ko);
        pump_until(&mut app, Duration::from_secs(30), |a| {
            a.chain.region_choices()[Role::Wt].is_some()
                && a.chain.object(Role::Ko).is_some()
                && settled(a)
        });
        app.chain.choose_region(Role::Wt, 0);
        pump_until(&mut app, Duration::from_secs(60), compared_and_settled);
        app
    }

    fn ko_drawn(app: &CompareApp) -> bool {
        app.shown().layers().iter().any(|l| l.key == LayerKey::Ko)
    }

    fn shown_run(app: &CompareApp) -> Option<Run> {
        app.export_state(None).run
    }

    fn assert_old_results_gone(app: &CompareApp, after: &str) {
        assert!(
            !ko_drawn(app),
            "after {after}: KO is not drawn at the old pose"
        );
        assert!(
            app.chain.results().nested.is_none(),
            "after {after}: no nested surfaces"
        );
        assert!(
            shown_run(app).is_none(),
            "after {after}: no numbers to save"
        );
        assert!(!app.setups_ready(), "after {after}: no setup to apply");
    }

    #[test]
    fn the_largest_differences_follow_the_surface_shown_and_turn_the_view_to_a_spot() {
        let (mut app, _dir) = compared_spheres("spots");
        let c = app.chain.results().comparisons.cloned().unwrap();
        let list = app.current_spots(&c).unwrap();
        assert_eq!(list.role, Role::Wt);
        assert_eq!(list.spots.len(), spots::COUNT);
        let sizes: Vec<f32> = list.spots.iter().map(|s| s.spot.distance.abs()).collect();
        assert!(
            sizes.windows(2).all(|w| w[0] >= w[1]),
            "largest first: {sizes:?}"
        );
        assert!((list.share(0.0).unwrap() - 1.0).abs() < 1e-6);
        assert_eq!(list.share(1e6), Some(0.0));
        let first = list.spots[0].position;

        app.look.view = ViewMode::Overlay;
        app.show_spot(0);
        assert_eq!(app.look.view, ViewMode::Distance);
        assert_eq!(app.camera.target, first);
        assert!(
            (app.camera.eye() - first).dot(app.spots.as_ref().unwrap().spots[0].outward) > 0.0,
            "seen from outside"
        );
        assert_eq!(app.marked_spot, Some(0));

        app.look.distance.show = Role::Ko;
        assert_eq!(app.current_spots(&c).unwrap().role, Role::Ko);
        assert_eq!(app.marked_spot, None, "a new list clears the mark");
    }

    #[test]
    fn swapping_trades_the_files_keeps_the_names_and_compares_again() {
        let (mut app, _dir) = compared_spheres("swap");
        app.names = SurfaceNames::new("Control", "Mutant");
        let path = |app: &CompareApp, role| app.chain.object(role).unwrap().path.clone();
        let (first, second) = (path(&app, Role::Wt), path(&app, Role::Ko));
        let ratio = |app: &CompareApp| {
            let c = app.chain.results().comparisons.unwrap();
            c.fit(FitKind::Rigid).unwrap().volume_ratio
        };
        let before = ratio(&app);
        assert_eq!(app.recent.len(), 1);

        assert_eq!(app.swap(), Ok(()));
        assert!(
            app.chain.results().comparisons.is_none(),
            "the old pair's numbers go at once"
        );
        pump_until(&mut app, Duration::from_secs(60), compared_and_settled);
        assert_eq!(
            (path(&app, Role::Wt), path(&app, Role::Ko)),
            (second, first)
        );
        assert_eq!(app.names, SurfaceNames::new("Control", "Mutant"));
        let after = ratio(&app);
        assert!((before * after - 1.0).abs() < 1e-3, "{before} then {after}");
        assert_eq!(app.recent.len(), 1, "the swapped pair replaces its entry");
        assert_eq!(app.recent[0].0[0].path, path(&app, Role::Wt));
    }

    #[test]
    fn swapping_waits_for_a_file_still_loading() {
        let dir = TempDir::new("swap-wait");
        let a = write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0);
        let mut app = stepped_app();
        assert_eq!(
            app.swap(),
            Err(SwapRefused::NothingOpen),
            "nothing to swap yet"
        );
        app.open(Role::Wt, a);
        assert_eq!(
            app.swap(),
            Err(SwapRefused::StillLoading),
            "the file is still loading"
        );
        pump_until(&mut app, Duration::from_secs(30), settled);
        assert_eq!(app.swap(), Ok(()), "one file can move to the other slot");
        pump_until(&mut app, Duration::from_secs(30), settled);
        assert!(app.chain.object(Role::Wt).is_none() && app.chain.object(Role::Ko).is_some());
    }

    #[test]
    fn a_recent_pair_reopens_each_file_in_its_slot_and_region() {
        let dir = TempDir::new("recent-reopen");
        let app = pair_with_two_region_wt(&dir);
        let pair = app.recent[0].clone();
        let region = app.chain.object(Role::Wt).unwrap().region.clone();
        assert!(region.is_some());
        assert_eq!(pair.0[0].region, region);

        let mut again = stepped_app();
        again.open_recent(&pair);
        pump_until(&mut again, Duration::from_secs(60), |a| {
            a.chain.region_choices()[Role::Wt].is_some() || compared_and_settled(a)
        });
        assert!(
            again.chain.region_choices()[Role::Wt].is_none(),
            "no region picker for a known region"
        );
        assert_eq!(again.chain.object(Role::Wt).unwrap().region, region);
        assert!(
            again.chain.can_change_region(Role::Wt),
            "its other regions stay on offer"
        );
        assert_eq!(again.recent, vec![pair]);
    }

    #[test]
    fn choosing_a_region_hides_the_old_results_at_once() {
        let dir = TempDir::new("region-hides");
        let mut app = pair_with_two_region_wt(&dir);
        app.look.view = ViewMode::Nested;
        pump_until(&mut app, Duration::from_secs(60), nested_ready);
        app.look.view = ViewMode::Overlay;
        let old = shown_run(&app).unwrap().comparisons;

        app.chain.change_region(Role::Wt);
        app.chain.choose_region(Role::Wt, 1);
        assert_old_results_gone(&app, "choosing another region");
        app.pump();
        assert_old_results_gone(&app, "a pump while it loads");
        pump_until(&mut app, Duration::from_secs(60), |a| {
            settled(a) && shown_run(a).is_some()
        });
        let run = shown_run(&app).unwrap();
        assert_eq!(run.wt.region.as_deref(), Some("large"));
        assert!(!Arc::ptr_eq(&run.comparisons, &old), "the new region's");
    }

    #[test]
    fn a_failed_region_change_gives_the_same_picture_back() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let dir = TempDir::new("failed-gives-colours-back");
        let mut app = pair_with_two_region_wt(&dir);
        app.view_px = [64, 48];
        app.look.view = ViewMode::Thickness;
        app.look.thickness.mode = ThicknessMode::Ko;
        let before = app.screenshot_request(&rs).expect("rendered").image;

        let junk = dir.join("junk.stl");
        std::fs::write(&junk, "this is not an stl").unwrap();
        app.chain.change_region(Role::Wt);
        app.chain.choose_region(Role::Wt, 1);
        app.open(Role::Wt, junk);
        app.sync_gpu(&rs);
        pump_until(&mut app, Duration::from_secs(60), |a| {
            settled(a) && a.chain.results().file_errors[Role::Wt].is_some()
        });
        app.look.view = ViewMode::Thickness;
        let after = app.screenshot_request(&rs).expect("rendered").image;
        assert!(before == after, "KO coloured by its thickness, as before");
    }

    const WT_RADIUS: f32 = 20.0;

    pub(super) fn nested_pair(tag: &str, center: Vec3, r: f32) -> (CompareApp, TempDir) {
        let dir = TempDir::new(tag);
        let a = write_sphere(&dir, "a.stl", Vec3::ZERO, WT_RADIUS);
        let b = write_sphere(&dir, "b.stl", center, r);
        let mut app = stepped_app();
        app.open(Role::Wt, a);
        app.open(Role::Ko, b);
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.chain.results().comparisons.is_some() && settled(x)
        });
        app.look.view = ViewMode::Nested;
        pump_until(&mut app, Duration::from_secs(60), nested_ready);
        (app, dir)
    }

    #[test]
    fn the_nested_view_has_a_key_and_a_white_png_keeps_it_with_dark_ink() {
        let (mut app, _dir) = nested_pair("nested-key", Vec3::new(3.0, 0.0, 0.0), WT_RADIUS);
        app.names = SurfaceNames::new("Control", "Mutant");
        let labels = |app: &CompareApp| -> Vec<String> {
            let key = app.shown().frame(1.0, [0.0; 2], &app.units, &app.names).key;
            key.map(|k| k.entries.into_iter().map(|e| e.label).collect())
                .unwrap_or_default()
        };
        assert_eq!(
            labels(&app),
            [
                "Control outside Mutant",
                "Mutant outside Control",
                "Where they meet"
            ]
        );
        let run = shown_run(&app).unwrap();
        assert!(run.view.key.is_some(), "the PNG gets the key too");
        assert_eq!(run.view.background, Background::Plain);

        app.look.export_background = ExportBackground::White;
        app.look.checkerboard = true;
        let run = shown_run(&app).unwrap();
        assert_eq!(
            run.view.background,
            Background::White,
            "white replaces the checkerboard"
        );
        assert!(
            matches!(
                app.shown()
                    .frame(1.0, [0.0; 2], &app.units, &app.names)
                    .background,
                Background::Checker { .. }
            ),
            "the 3D view on screen keeps its own background"
        );

        app.look.view = ViewMode::Overlay;
        let names = [Role::Wt, Role::Ko].map(|r| app.names.of(r).to_string());
        assert_eq!(labels(&app), names, "Overlay keys which surface is which");
        app.look.overlay.show_ko = false;
        assert!(
            labels(&app).is_empty(),
            "nothing to tell apart with one surface"
        );
        app.look.overlay.show_ko = true;
        app.look.view = ViewMode::Distance;
        assert!(labels(&app).is_empty(), "the colour bar is Distance's key");
    }

    fn assert_shown_strands_current(app: &CompareApp) -> Option<&NestedState> {
        let draw = app.strand_draw();
        if !draw.show_strands {
            return None;
        }
        assert!(draw.width_px > 0.0, "strands shown with no width");
        let results = app.chain.results();
        let n = results.nested.expect("strands drawn without surfaces");
        let active = results.active_fit.expect("strands without a fit").kind;
        assert_eq!(n.fit, active, "strands of another fit");
        let c = results.comparisons.expect("strands without comparisons");
        assert!(n.comparisons.is_current(c), "strands of older comparisons");
        assert_eq!(Some(c.key.voxel), app.chain.current_voxel(), "older voxel");
        assert_eq!(
            Some(n.glyphs.spacing),
            app.size(SizeOption::GlyphSpacing),
            "older spacing"
        );
        Some(n)
    }

    #[test]
    fn strands_and_crosses_are_drawn_only_while_they_match_the_look() {
        let (mut app, _dir) = nested_pair("draw-current", Vec3::new(1.0, 0.0, 0.0), 22.0);
        pump_until(&mut app, Duration::from_secs(60), crosses_ready);
        let draw = app.strand_draw();
        assert!(draw.show_strands && draw.show_crosses);
        assert_eq!(draw.width_px, STRAND_WIDTH_POINTS * app.view_ppp);

        let glyph = app.size(SizeOption::GlyphSpacing).unwrap();
        app.look.sizes.glyph_spacing = AutoOr::Set(1.5 * glyph);
        let draw = app.strand_draw();
        assert!(!draw.show_strands, "strands of another spacing");
        assert!(draw.show_crosses, "the crosses follow the glyphs built");
        app.look.sizes.glyph_spacing = AutoOr::Auto;

        let wall = app.chain.wt_wall().unwrap() as f32;
        app.look.sizes.max_gap = AutoOr::Set(0.5 * wall);
        assert!(app.strand_draw().show_strands, "drawn while they refilter");

        let spacing = app.look.sizes.cross_spacing;
        app.look.sizes.cross_spacing = Size::times(12.0);
        let draw = app.strand_draw();
        assert!(!draw.show_crosses, "crosses of another spacing");
        assert!(draw.show_strands);
        app.look.sizes.cross_spacing = spacing;
        app.look.nested.show_crosses = false;
        assert!(!app.strand_draw().show_crosses);
        app.look.nested.show_crosses = true;
        assert!(app.strand_draw().show_crosses);

        assert_eq!(
            app.shown().layers()[0].style,
            Style::Owner { outline: true }
        );
        app.look.nested.outline = false;
        assert_eq!(
            app.shown().layers()[0].style,
            Style::Owner { outline: false }
        );

        assert!(app.chain.select_fit(FitKind::Scaled));
        assert!(draws_no_lines(&app), "another fit's");
        assert!(app.chain.results().nested.is_none() && !app.no_overlap());
    }

    #[test]
    fn a_new_pair_starts_with_automatic_glyph_spacing_and_max_gap() {
        let (mut app, _dir) = compared_spheres("new-pair-sizes");
        app.look.sizes.glyph_spacing = AutoOr::Set(9.0);
        app.look.sizes.max_gap = AutoOr::Set(9.0);
        reload(&mut app, Role::Ko);
        assert!(!app.look.sizes.glyph_spacing.is_set());
        assert!(!app.look.sizes.max_gap.is_set());
    }

    #[test]
    fn solid_look_is_default_and_draws_strands_on_top() {
        let (mut app, _dir) = nested_pair("look-solid", Vec3::new(1.0, 0.0, 0.0), 22.0);
        let union = |opacity| LayerDraw {
            key: LayerKey::Union,
            model: Mat4::IDENTITY,
            style: Style::Owner { outline: true },
            opacity,
        };
        assert_eq!(app.look.nested.mode, NestedMode::Solid);
        assert_eq!(app.shown().layers(), [union(1.0)]);
        assert_eq!(
            app.strand_draw(),
            StrandDraw {
                width_px: 2.0,
                on_top: true,
                show_strands: true,
                show_crosses: true,
            }
        );
        app.view_ppp = 2.0;
        assert_eq!(app.strand_draw().width_px, 4.0);
        app.view_ppp = 1.0;

        app.look.nested.mode = NestedMode::SeeThrough;
        assert_eq!(app.look.nested.union_opacity, 0.35);
        assert_eq!(
            app.shown().layers(),
            [
                LayerDraw {
                    key: LayerKey::Intersection,
                    model: Mat4::IDENTITY,
                    style: Style::Swatch(Swatch::Overlap),
                    opacity: 1.0,
                },
                union(0.35),
            ]
        );
        assert_eq!(
            app.strand_draw(),
            StrandDraw {
                width_px: 2.0,
                on_top: false,
                show_strands: true,
                show_crosses: true,
            }
        );
        app.look.nested.union_opacity = 0.6;
        assert_eq!(app.shown().layers()[1], union(0.6));
    }

    #[test]
    fn checkerboard_applies_to_every_view() {
        let mut app = stepped_app();
        assert!(!app.look.checkerboard && !app.look.smooth_surfaces);
        assert_eq!(app.background(), Background::Plain);
        app.look.checkerboard = true;
        for view in ViewMode::ALL {
            app.look.view = view;
            assert_eq!(
                app.background(),
                Background::Checker {
                    square_px: render::CHECKER_POINTS,
                    origin_px: [0.0; 2],
                }
            );
        }
        app.view_ppp = 1.5;
        assert_eq!(
            app.background(),
            Background::Checker {
                square_px: 1.5 * render::CHECKER_POINTS,
                origin_px: [0.0; 2],
            }
        );
    }

    #[test]
    fn smoothing_and_the_checkerboard_reach_the_screenshot() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, _dir) = nested_pair("smooth-gpu", Vec3::new(1.0, 0.0, 0.0), 22.0);
        app.look.export_size = ExportSize::MatchView;
        app.view_px = [64, 48];
        app.reset_view();
        let raw = app.screenshot_request(&rs).expect("rendered").image;
        assert!(scene_holds_nested_meshes(&app));
        assert_eq!(app.look.view, ViewMode::Nested);
        assert!(!app.shown().mesh(LayerKey::Union).unwrap().smoothed);
        let view_w = app.view_px[0];
        let in_first_light_square = |img: &image::RgbaImage| {
            let square_px = img.width() / view_w * render::CHECKER_POINTS as u32;
            img.get_pixel(square_px + 8, 2).0
        };
        let [r, g, b] = render::BACKGROUND.0;
        assert_eq!(in_first_light_square(&raw), [r, g, b, 255]);

        app.look.smooth_surfaces = true;
        pump_until(&mut app, Duration::from_secs(60), |a| {
            settled(a) && a.shown().mesh(LayerKey::Union).unwrap().smoothed
        });
        let smooth = app.screenshot_request(&rs).expect("rendered").image;
        assert!(scene_holds_nested_meshes(&app));
        assert!(app.shown().mesh(LayerKey::Union).unwrap().smoothed);
        let objects_smoothed = |app: &CompareApp| {
            [Role::Wt, Role::Ko].map(|role| {
                let smoothed = app.shown().mesh(role.layer())?.smoothed;
                scene_holds(app, Slot::Mesh(role.layer())).then_some(smoothed)
            })
        };
        assert_eq!(objects_smoothed(&app), [Some(true); 2]);
        assert!(raw != smooth, "the smoothed surfaces show");

        app.look.view = ViewMode::Distance;
        app.screenshot_request(&rs).expect("rendered");
        assert!(scene_holds_scalars(&app));
        app.look.smooth_surfaces = false;
        app.pump();
        app.screenshot_request(&rs).expect("rendered");
        assert_eq!(objects_smoothed(&app), [Some(false); 2]);
        assert!(scene_holds_scalars(&app));

        app.look.view = ViewMode::Nested;
        app.look.checkerboard = true;
        let checker = app.screenshot_request(&rs).expect("rendered").image;
        let [r, g, b] = render::CHECKER_LIGHT.0;
        assert_eq!(in_first_light_square(&checker), [r, g, b, 255]);
    }

    #[test]
    fn the_pattern_reaches_screenshots_and_figures_but_not_heat_maps() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, _dir) = nested_pair("pattern-gpu", Vec3::new(1.0, 0.0, 0.0), 22.0);
        app.view_px = [96, 72];
        app.reset_view();
        let shots = |app: &mut CompareApp| {
            let shot = app.screenshot_request(&rs).expect("rendered").image;
            let figure = app.figure_request(&rs).expect("rendered");
            (shot, figure.wt, figure.ko, figure.scene)
        };
        let plain = shots(&mut app);
        app.look.surface_pattern = SurfacePattern::Checker;
        let checker = shots(&mut app);
        assert!(plain.0 != checker.0, "the screenshot shows the pattern");
        assert!(plain.1 != checker.1, "the figure's WT panel too");
        assert!(plain.2 != checker.2, "and its KO panel");
        assert!(plain.3 != checker.3, "and its scene");

        app.look.view = ViewMode::Distance;
        app.look.surface_pattern = SurfacePattern::None;
        let heat = app.screenshot_request(&rs).expect("rendered").image;
        app.look.surface_pattern = SurfacePattern::Stripes;
        let striped = app.screenshot_request(&rs).expect("rendered").image;
        assert!(heat == striped, "the Scalar surface is never patterned");
        app.look.distance.other_opacity = 0.5;
        let other = app.screenshot_request(&rs).expect("rendered").image;
        app.look.surface_pattern = SurfacePattern::None;
        let other_plain = app.screenshot_request(&rs).expect("rendered").image;
        assert!(other != other_plain, "the other surface is patterned");
    }

    fn is_wt_hue(px: image::Rgba<u8>) -> bool {
        let [red, green, blue, _] = px.0.map(i32::from);
        blue > red + 30 && blue > green
    }

    fn is_ko_hue(px: image::Rgba<u8>) -> bool {
        let [red, green, blue, _] = px.0.map(i32::from);
        red > blue + 30 && red > green
    }

    fn wt_ko_pixels(img: &image::RgbaImage, r: export::PanelRect) -> (usize, usize) {
        let mut counts = (0, 0);
        for y in r.y..r.y + r.h {
            for x in r.x..r.x + r.w {
                let px = *img.get_pixel(x, y);
                if is_wt_hue(px) {
                    counts.0 += 1;
                } else if is_ko_hue(px) {
                    counts.1 += 1;
                }
            }
        }
        counts
    }

    #[test]
    fn figure_panel_pixels() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, _dir) = nested_pair("figure-pixels", Vec3::new(1.0, 0.0, 0.0), 22.0);
        app.look.export_size = ExportSize::MatchView;
        assert_eq!(app.look.palette, Palette::default());
        app.view_px = [160, 120];
        app.reset_view();
        let request = app.figure_request(&rs).expect("rendered");
        let d = request.layout;
        assert_eq!(
            d.scene.size(),
            [320, 240],
            "the 3D view at twice the view's size"
        );
        for (img, r) in [
            (&request.wt, d.wt),
            (&request.ko, d.ko),
            (&request.scene, d.scene),
        ] {
            assert_eq!(img.dimensions(), (r.w, r.h));
        }
        assert_eq!(
            Some(request.scene_annotations.caption.clone()),
            app.caption(),
            "the 3D view's own caption"
        );
        assert_eq!(
            request.scene_annotations.letter,
            Some(export::SCENE_PANEL_LETTER),
            "lettered C in its top left corner, as the figure's third panel"
        );
        let raw_wt = request.wt.clone();
        let raw_ko = request.ko.clone();
        let img = request.compose();
        assert_eq!(img.dimensions(), (d.canvas[0], d.canvas[1]));

        let (wt, ko) = wt_ko_pixels(&img, d.wt);
        assert!(wt > 500 && ko == 0, "WT panel: {wt} WT, {ko} KO pixels");
        let (wt, ko) = wt_ko_pixels(&img, d.ko);
        assert!(ko > 500 && wt == 0, "KO panel: {wt} WT, {ko} KO pixels");
        let (wt, ko) = wt_ko_pixels(&img, d.scene);
        assert!(
            wt > 0 && ko > 0 && wt + ko > 500,
            "the scene shows the owners: {wt} WT, {ko} KO"
        );

        let [r, g, b] = render::BACKGROUND.0;
        let gutter = image::Rgba([r, g, b, 255]);
        let g = export::FIGURE_GUTTER;
        for (x, y) in [
            (0, 0),
            (g - 1, g + 10),
            (d.wt.x + d.wt.w + g / 2, d.wt.y + 10),
            (d.wt.x + 10, d.wt.y + d.wt.h + g / 2),
            (d.canvas[0] - 1, d.canvas[1] - 1),
            (d.scene.x - 1, d.scene.y + 10),
        ] {
            assert_eq!(*img.get_pixel(x, y), gutter, "({x}, {y})");
        }

        let label_pixels = |raw: &image::RgbaImage, r: export::PanelRect| {
            (0..r.h / 2)
                .flat_map(|y| (0..r.w / 2).map(move |x| (x, y)))
                .filter(|&(x, y)| img.get_pixel(r.x + x, r.y + y) != raw.get_pixel(x, y))
                .count()
        };
        assert!(label_pixels(&raw_wt, d.wt) > 20, "WT label");
        assert!(label_pixels(&raw_ko, d.ko) > 20, "KO label");
    }

    fn centroid_px(img: &image::RgbaImage, hue: fn(image::Rgba<u8>) -> bool) -> (f32, f32) {
        let (mut n, mut sx, mut sy) = (0.0f32, 0.0f32, 0.0f32);
        for (x, y, p) in img.enumerate_pixels() {
            if hue(*p) {
                n += 1.0;
                sx += x as f32;
                sy += y as f32;
            }
        }
        assert!(n > 0.0, "no surface pixels in the panel");
        (sx / n, sy / n)
    }

    #[test]
    fn figure_ko_panel_follows_the_total_pose() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, _dir) = nested_pair("figure-pose", Vec3::new(1.0, 0.0, 0.0), 22.0);
        app.view_px = [160, 120];
        app.reset_view();
        let offset = |figure: &export::FigureRequest| {
            let (kx, ky) = centroid_px(&figure.ko, is_ko_hue);
            let (wx, wy) = centroid_px(&figure.wt, is_wt_hue);
            (kx - wx, ky - wy)
        };
        let before = app.figure_request(&rs).expect("rendered");
        let (x0, y0) = offset(&before);

        let nudge = Nudge {
            rot_deg: [0.0; 3],
            shift: [12.0, 9.0, 6.0],
        };
        let active = app.chain.active();
        app.set_nudge(active, nudge);
        assert_eq!(
            app.chain.ko_model(),
            app.chain.total_pose(active).map(|p| p.to_mat4()),
            "KO is drawn at the total pose"
        );
        settle_recompute(&mut app);
        let after = app.figure_request(&rs).expect("rendered");
        assert_ne!(after.ko, before.ko, "KO moves with the nudge");
        let (x1, y1) = offset(&after);
        let moved = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
        assert!(moved > 4.0, "KO silhouette moved {moved} px against WT's");
    }

    #[test]
    fn the_figure_tiles_frame_the_pair_whatever_the_3d_views_zoom_and_pan() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, _dir) = compared_spheres("figure-tile-framing");
        app.look.export_size = ExportSize::Custom(PngSize::new(400, 300).unwrap());
        app.view_px = [400, 300];
        app.reset_view();
        let framed = app.figure_request(&rs).expect("rendered");
        app.camera.distance *= 4.0;
        app.camera.pan(60.0, -40.0, 300.0);
        let moved = app.figure_request(&rs).expect("rendered");
        assert_ne!(moved.scene, framed.scene, "the 3D view follows the camera");
        assert_eq!(moved.wt, framed.wt, "the WT tile does not");
        assert_eq!(moved.ko, framed.ko, "nor the KO tile");
        let share = |img: &image::RgbaImage| {
            img.pixels().filter(|p| is_wt_hue(**p)).count() as f64
                / f64::from(img.width() * img.height())
        };
        assert!(
            share(&framed.wt) > 0.25,
            "WT fills its tile: {}",
            share(&framed.wt)
        );
    }

    #[test]
    fn a_scaled_ko_tile_is_drawn_at_wt_s_size_and_says_so() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, _dir) = compared_spheres("figure-ko-fit");
        app.names = SurfaceNames::new("Ctl", "Mut");
        app.look.export_size = ExportSize::Custom(PngSize::new(400, 300).unwrap());
        app.view_px = [400, 300];
        app.reset_view();
        let mut tile = |fit| {
            app.chain.select_fit(fit);
            pump_until(&mut app, Duration::from_secs(60), settled);
            let figure = app.figure_request(&rs).expect("rendered");
            let raw = figure.ko.clone();
            let wt_pixels = figure.wt.pixels().filter(|p| is_wt_hue(**p)).count() as f64;
            let label = figure.ko_label.clone();
            let d = figure.layout;
            let composed = figure.compose();
            let label_end = (0..d.ko.w)
                .filter(|&x| {
                    (0..d.ko.h / 4)
                        .any(|y| composed.get_pixel(d.ko.x + x, d.ko.y + y) != raw.get_pixel(x, y))
                })
                .max()
                .expect("a name on the KO tile");
            let ko_pixels = raw.pixels().filter(|p| is_ko_hue(**p)).count() as f64;
            (label, label_end, ko_pixels / wt_pixels)
        };
        let rigid = tile(FitKind::Rigid);
        let scaled = tile(FitKind::Scaled);
        let as_exported = tile(FitKind::AsExported);
        assert_eq!(rigid.0, "B  Mut", "panel B, the name typed for surface 2");
        assert!(
            scaled.0.starts_with("B  Mut · scaled ×0.909"),
            "{}",
            scaled.0
        );
        assert_eq!(as_exported.0, "B  Mut · as exported");
        assert!(scaled.1 > rigid.1 + 40, "the fit is written on the tile");
        assert!(
            (rigid.2 - (22.0f64 / 20.0).powi(2)).abs() < 0.04,
            "rigid, KO's radius 22 is drawn larger than WT's 20: {} of WT's area",
            rigid.2
        );
        assert!(
            (scaled.2 - 1.0).abs() < 0.04,
            "scaled, KO is drawn at WT's size: {} of WT's area",
            scaled.2
        );
    }

    #[test]
    fn a_huge_view_gives_a_figure_within_the_texture_limit() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let max = rs.device.limits().max_texture_dimension_2d;
        let (mut app, _dir) = compared_spheres("figure-huge");
        app.look.export_size = ExportSize::MatchView;
        app.view_px = [5_000, 20_000];
        let request = app.figure_request(&rs).expect("rendered");
        let d = request.layout;
        for (img, r) in [
            (&request.wt, d.wt),
            (&request.ko, d.ko),
            (&request.scene, d.scene),
        ] {
            assert_eq!(img.dimensions(), (r.w, r.h));
            assert!(r.w <= max && r.h <= max, "{r:?} within {max}");
        }
        let pixels = u64::from(d.scene.w) * u64::from(d.scene.h);
        assert!(pixels <= export::MAX_EXPORT_PIXELS, "{:?}", d.scene);
        assert!(
            d.scene.h == max || pixels > export::MAX_EXPORT_PIXELS * 98 / 100,
            "as large as allowed: {:?}",
            d.scene
        );
        let aspect = d.scene.w as f64 / d.scene.h as f64;
        assert!((aspect - 0.25).abs() < 0.001, "the view's aspect: {aspect}");
        let canvas = request.compose();
        assert_eq!(canvas.dimensions(), (d.canvas[0], d.canvas[1]));
        assert!(
            canvas.height() > max,
            "the canvas itself may exceed the GPU limit"
        );
    }

    #[test]
    fn the_3d_view_png_is_the_figure_s_bottom_panel() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, _dir) = nested_pair("png-is-panel", Vec3::new(1.0, 0.0, 0.0), 22.0);
        app.look.view = ViewMode::Nested;
        pump_until(&mut app, Duration::from_secs(60), nested_ready);
        app.look.checkerboard = true;
        app.reset_view();
        app.view_px = [300, 200];
        for (size, view_ppp) in [
            (ExportSize::Custom(PngSize::new(480, 270).unwrap()), 1.0),
            (ExportSize::MatchView, 2.0),
        ] {
            app.look.export_size = size;
            app.view_ppp = view_ppp;
            let shot = app.screenshot_request(&rs).expect("rendered");
            let figure = app.figure_request(&rs).expect("rendered");
            assert!(shot.image == figure.scene, "{size:?}: the same pixels");
            let lettered = export::Annotations {
                letter: Some(export::SCENE_PANEL_LETTER),
                ..shot.annotations
            };
            assert_eq!(lettered, figure.scene_annotations, "{size:?}: lettered C");
        }
    }

    #[test]
    fn a_fixed_png_size_gives_the_same_pngs_whatever_the_window_or_the_screen() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, _dir) = nested_pair("png-size-window", Vec3::new(1.0, 0.0, 0.0), 22.0);
        pump_until(&mut app, Duration::from_secs(60), nested_ready);
        app.look.view = ViewMode::Nested;
        app.look.checkerboard = true;
        app.reset_view();
        let pngs = |app: &mut CompareApp, view_px, ppp| {
            app.view_px = view_px;
            app.view_ppp = ppp;
            let shot = app.screenshot_request(&rs).expect("rendered").image;
            let figure = app.figure_request(&rs).expect("rendered").compose();
            (shot, figure)
        };
        let windows = [([300, 500], 1.0), ([900, 400], 2.0)];

        app.look.export_size = ExportSize::Custom(PngSize::new(480, 270).unwrap());
        let [a, b] = windows.map(|(view, ppp)| pngs(&mut app, view, ppp));
        assert_eq!(a.0.dimensions(), (480, 270));
        let figure = export::figure_layout([480, 270]).canvas;
        assert_eq!(a.1.dimensions(), (figure[0], figure[1]));
        assert!(a.0 == b.0, "the 3D view PNG is the same, pixel for pixel");
        assert!(a.1 == b.1, "so is the figure panel");

        app.look.export_size = ExportSize::MatchView;
        let [a, b] = windows.map(|(view, ppp)| pngs(&mut app, view, ppp));
        assert_eq!(a.0.dimensions(), (600, 1000));
        assert_eq!(b.0.dimensions(), (1800, 800));
        let (thin, thick) = (
            pngs(&mut app, [300, 500], 1.0),
            pngs(&mut app, [300, 500], 2.0),
        );
        assert!(thin.0 != thick.0, "Match view draws lines for the screen");
    }

    #[test]
    fn a_setup_brings_back_its_png_size() {
        let (mut app, _dir) = compared_spheres("png-size-setup");
        let three_two = ExportSize::Preset(export::PNG_PRESETS[1]);
        app.look.export_size = three_two;
        assert_eq!(app.save_setup_as("Figure 2"), SaveOutcome::Saved);
        app.look.export_size = ExportSize::MatchView;
        assert_eq!(app.save_setup_as("On screen"), SaveOutcome::Saved);
        assert_eq!(app.apply_setup("Figure 2"), Ok(()));
        assert_eq!(app.look.export_size, three_two);
        assert_eq!(app.apply_setup("On screen"), Ok(()));
        assert_eq!(app.look.export_size, ExportSize::MatchView);

        app.look.export_size = three_two;
        app.setups.put(setups::Setup {
            name: "From an older version".into(),
            ..setups::Setup::default()
        });
        assert_eq!(app.apply_setup("From an older version"), Ok(()));
        assert_eq!(
            app.look.export_size,
            ExportSize::MatchView,
            "a setup saved before sizes were was made at Match view"
        );
    }

    #[test]
    fn the_export_section_says_how_big_each_png_is() {
        let (mut app, _dir) = compared_spheres("png-size-ui");
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let sizes = |[width, height]: [u32; 2]| {
            let [fw, fh] = export::figure_layout([width, height]).canvas;
            format!("3D view {width} × {height} px, figure panel {fw} × {fh} px.")
        };
        let out = h.step(&mut app, vec![]);
        assert_eq!(
            painted(&out, &sizes([2400, 1800])).len(),
            1,
            "a new user's PNGs are 4:3"
        );
        let out = pick_in_menu(&mut h, &mut app, "4:3", "Match view");
        assert_eq!(painted(&out, "Follows the window.").len(), 1);
        let out = pick_in_menu(&mut h, &mut app, "Match view", "16:9 · 2400 × 1350");
        assert_eq!(
            app.look.export_size,
            ExportSize::Preset(export::PNG_PRESETS[3])
        );
        assert_eq!(painted(&out, &sizes([2400, 1350])).len(), 1);
        assert_eq!(painted(&out, "16:9").len(), 1, "the choice is named");
        assert!(!painted(&out, "Save 3D view…").is_empty());
        assert!(!painted(&out, "Save figure panel…").is_empty());
    }

    fn pick_in_menu(
        h: &mut Harness,
        app: &mut CompareApp,
        current: &str,
        item: &str,
    ) -> egui::FullOutput {
        let out = h.step(app, vec![]);
        h.click(app, painted(&out, current)[0].center());
        let out = h.step(app, vec![]);
        h.click(app, painted(&out, item)[0].center());
        h.step(app, vec![])
    }

    #[test]
    fn custom_png_size_is_picked_from_any_size_and_alone_shows_its_boxes() {
        let (mut app, _dir) = compared_spheres("png-size-custom");
        app.look.export_size = ExportSize::MatchView;
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let size = |app: &CompareApp| app.look.export_size.fixed();
        let four_three = PngSize::new(2400, 1800).unwrap();

        let out = pick_in_menu(&mut h, &mut app, "Match view", "4:3 · 2400 × 1800");
        assert_eq!(size(&app), Some(four_three));
        assert!(
            painted(&out, "2400").is_empty(),
            "a preset has no size boxes"
        );

        let out = pick_in_menu(&mut h, &mut app, "4:3", "Custom");
        assert_eq!(
            size(&app),
            Some(four_three),
            "Custom starts from the size now"
        );
        assert_eq!(painted(&out, "Custom").len(), 1, "the menu says Custom");
        assert_eq!(painted(&out, "2400").len(), 1);
        assert_eq!(painted(&out, "1800").len(), 1);

        h.click(&mut app, painted(&out, "2400")[0].center());
        h.type_text(&mut app, "3000", |_, _| {});
        h.press(&mut app, NO_KEYS, egui::Key::Enter);
        assert_eq!(size(&app), PngSize::new(3000, 1800));

        let out = pick_in_menu(&mut h, &mut app, "Custom", "16:9 · 2400 × 1350");
        assert_eq!(size(&app), PngSize::new(2400, 1350));
        assert_eq!(painted(&out, "16:9").len(), 1);
        assert!(painted(&out, "2400").is_empty(), "a preset hides the boxes");

        pick_in_menu(&mut h, &mut app, "16:9", "Match view");
        let out = pick_in_menu(&mut h, &mut app, "Match view", "Custom");
        let Some(frozen) = size(&app) else {
            panic!("Custom from Match view keeps the size the PNG had");
        };
        let [w, h] = frozen.get();
        assert_eq!(painted(&out, &w.to_string()).len(), 1);
        assert_eq!(painted(&out, &h.to_string()).len(), 1);
    }

    #[test]
    fn the_png_size_is_saved_and_restored() {
        let (path, _dir) = settings_file("settings-png-size");
        let three_two = ExportSize::Preset(export::PNG_PRESETS[1]);
        let mut app = CompareApp::with_settings(Some(path.clone()));
        assert_eq!(
            app.look.export_size.label(),
            "4:3",
            "a new user starts at the 4:3 preset"
        );
        app.look.export_size = three_two;
        app.settings_debounce = Debounce::new(Duration::ZERO);
        let start = Instant::now();
        while load_settings(&path).export_size != three_two {
            assert!(start.elapsed() < Duration::from_secs(10), "never saved");
            app.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
        let restarted = CompareApp::with_settings(Some(path));
        assert_eq!(restarted.look.export_size, three_two);
    }

    fn fraction_of(part: egui::Rect, whole: egui::Rect) -> egui::Rect {
        let scaled = |p: egui::Pos2| ((p - whole.min) / whole.size()).to_pos2();
        egui::Rect::from_min_max(scaled(part.min), scaled(part.max))
    }

    fn sides_within(a: egui::Rect, b: egui::Rect, within: f32) -> bool {
        [a.min - b.min, a.max - b.max]
            .iter()
            .all(|d| d.x.abs() < within && d.y.abs() < within)
    }

    fn image_rect(width: u32, height: u32) -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width as f32, height as f32))
    }

    fn drawn_box(img: &image::RgbaImage, area: egui::Rect) -> egui::Rect {
        let [r, g, b] = render::BACKGROUND.0;
        let background = image::Rgba([r, g, b, 255]);
        let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
        for (x, y, p) in img.enumerate_pixels() {
            if *p != background {
                let (x, y) = (x as f32, y as f32);
                lo = [lo[0].min(x), lo[1].min(y)];
                hi = [hi[0].max(x + 1.0), hi[1].max(y + 1.0)];
            }
        }
        fraction_of(egui::Rect::from_min_max(lo.into(), hi.into()), area)
    }

    #[test]
    fn the_viewfinder_frames_exactly_what_the_pngs_show() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, _dir) = compared_spheres("viewfinder");
        app.reset_view();
        app.camera.zoom(-200.0);
        app.camera.pan(30.0, 20.0, 300.0);
        for (view_px, png) in [
            ([300, 500], [480, 270]),
            ([600, 300], [300, 400]),
            ([500, 400], [400, 400]),
        ] {
            app.view_px = view_px;
            app.look.export_size = ExportSize::Custom(PngSize::new(png[0], png[1]).unwrap());
            let rect = egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(view_px[0] as f32, view_px[1] as f32),
            );
            let framing = Framing::new(
                app.look.export_size,
                app.camera,
                rect,
                max_png_side(Some(&rs)),
            );
            let frame = framing.frame.expect("a fixed size has a frame");
            let camera = framing.camera;
            app.sync_gpu(&rs);
            let shown = app
                .shown()
                .frame(app.view_ppp, [0.0; 2], &app.units, &app.names);
            let on_screen = app
                .scene
                .renderer_mut()
                .unwrap()
                .render_rgba(
                    &rs,
                    view_px,
                    &camera,
                    &shown.layers,
                    shown.strands,
                    shown.background,
                )
                .expect("rendered");
            let in_frame = drawn_box(&on_screen, frame);
            assert!(
                [in_frame.min, in_frame.max]
                    .iter()
                    .all(|p| (0.02..0.98).contains(&p.x) && (0.02..0.98).contains(&p.y)),
                "{view_px:?}: the spheres sit inside the frame: {in_frame:.3?}"
            );
            let shot = app.screenshot_request(&rs).expect("rendered").image;
            assert_eq!(shot.dimensions(), (png[0], png[1]));
            let figure = app.figure_request(&rs).expect("rendered");
            for (what, img) in [("3D view PNG", &shot), ("figure's 3D view", &figure.scene)] {
                let in_png = drawn_box(img, image_rect(img.width(), img.height()));
                assert!(
                    sides_within(in_png, in_frame, 0.015),
                    "{view_px:?} view, {png:?} PNG, {what}: the spheres span {in_png:.3?}, \
                     {in_frame:.3?} of the frame on screen"
                );
            }
        }
    }

    fn painted_viewfinder(out: &egui::FullOutput) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, found: &mut Option<egui::Rect>) {
            match shape {
                egui::Shape::Rect(r) if r.stroke.color == VIEWFINDER_EDGE => *found = Some(r.rect),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, found)),
                _ => {}
            }
        }
        let mut found = None;
        for clipped in &out.shapes {
            walk(&clipped.shape, &mut found);
        }
        found
    }

    #[test]
    fn the_png_frame_shows_while_the_pointer_is_on_a_save_button_and_the_view_holds_still() {
        let (mut app, _dir) = compared_spheres("preview-on-hover");
        app.look.view = ViewMode::Distance;
        app.look.export_size = ExportSize::Custom(PngSize::new(4000, 3000).unwrap());
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        assert_eq!(painted_viewfinder(&out), None, "no frame until exporting");
        let caption = |out: &egui::FullOutput| {
            painted_texts(out)
                .into_iter()
                .find(|(text, _)| text.starts_with("Distance — "))
                .expect("the caption is drawn")
        };
        let (free_text, free) = caption(&out);
        assert!(
            !free_text.contains('\n'),
            "the whole view's width: {free_text:?}"
        );
        assert!(
            (11.0..20.0).contains(&free.height()),
            "the caption at its own size, not the PNG's: {free:?}"
        );
        let (view_px, camera) = (app.view_px, app.camera);
        let save = leftmost(&out, "Save 3D view…");
        h.step(&mut app, vec![egui::Event::PointerMoved(save.center())]);
        let out = h.step(&mut app, vec![]);
        let frame = painted_viewfinder(&out).expect("the PNG's frame while on Save");
        let (_, framed) = caption(&out);
        assert!(frame.contains_rect(framed), "{framed:?} in {frame:?}");
        assert_ne!(
            framed, free,
            "the caption moves into the frame, at the PNG's scale"
        );
        assert_eq!(app.view_px, view_px, "the 3D view keeps its size");
        assert_eq!(app.camera, camera, "and its camera");
        h.step(
            &mut app,
            vec![egui::Event::PointerMoved(egui::pos2(700.0, 400.0))],
        );
        let out = h.step(&mut app, vec![]);
        assert_eq!(
            painted_viewfinder(&out),
            None,
            "gone when the pointer leaves"
        );
    }

    #[test]
    fn the_view_previews_an_export_from_the_frame_the_pointer_reaches_its_control() {
        let (mut app, _dir) = compared_spheres("preview-sources");
        app.look.view = ViewMode::Distance;
        app.look.export_size = ExportSize::Custom(PngSize::new(4000, 3000).unwrap());
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let away = egui::pos2(700.0, 400.0);
        let resting = h.step(&mut app, vec![egui::Event::PointerMoved(away)]);
        let markers = |out: &egui::FullOutput| painted(out, "1");
        assert!(!markers(&resting).is_empty(), "the Distance view's markers");
        let seen = |out: &egui::FullOutput| {
            (
                painted(out, VIEWFINDER_NOTE).len(),
                painted(out, MOVIE_VIEWFINDER_NOTE).len(),
                markers(out) != markers(&resting),
            )
        };
        assert_eq!(seen(&resting), (0, 0, false), "no preview at rest");
        let summary = painted_texts(&resting)
            .into_iter()
            .find(|(text, _)| text.starts_with("PNGs: "))
            .expect("the PNGs' summary over the Save buttons")
            .1;
        let png = (1, 0, true);
        let movie_frame = (0, 1, true);
        let movie_camera = (0, 0, true);
        for (what, at, want) in [
            (
                "the PNG controls",
                leftmost(&resting, "PNG background"),
                png,
            ),
            ("the PNGs' summary", summary, png),
            ("Save 3D view", leftmost(&resting, "Save 3D view…"), png),
            (
                "Save figure panel",
                leftmost(&resting, "Save figure panel…"),
                png,
            ),
            ("Save movie", leftmost(&resting, "Save movie…"), movie_frame),
            ("Movie turn", leftmost(&resting, "Movie turn"), movie_camera),
        ] {
            let out = h.step(&mut app, vec![egui::Event::PointerMoved(at.center())]);
            assert_eq!(seen(&out), want, "{what}, in the frame the pointer arrives");
            let out = h.step(&mut app, vec![]);
            assert_eq!(seen(&out), want, "{what}, while it stays");
            let out = h.step(&mut app, vec![egui::Event::PointerMoved(away)]);
            assert_eq!(seen(&out), (0, 0, false), "{what}: gone as it leaves");
        }

        let size_menu = leftmost(&resting, app.look.export_size.label());
        h.click(&mut app, size_menu.center());
        let out = h.step(&mut app, vec![egui::Event::PointerMoved(away)]);
        assert_eq!(
            seen(&out),
            png,
            "the PNG size menu, open with the pointer away"
        );
        h.press(&mut app, NO_KEYS, egui::Key::Escape);
        let out = h.step(&mut app, vec![]);
        assert_eq!(seen(&out), (0, 0, false), "and gone once it closes");
    }

    fn caption_box_in_png(caption: &str, size: ExportSize, png: [u32; 2]) -> egui::Rect {
        let [w, h] = png;
        let mut img = image::RgbaImage::from_pixel(w, h, image::Rgba([0, 0, 0, 255]));
        export::overlay(&mut img, caption, None, size.annotation_scale(png));
        let (mut lo, mut hi) = ([u32::MAX; 2], [0; 2]);
        for (x, y, p) in img.enumerate_pixels() {
            if p[0] > 60 {
                lo = [lo[0].min(x), lo[1].min(y)];
                hi = [hi[0].max(x + 1), hi[1].max(y + 1)];
            }
        }
        let letters =
            egui::Rect::from_min_max(lo.map(|v| v as f32).into(), hi.map(|v| v as f32).into());
        fraction_of(letters, image_rect(w, h))
    }

    #[test]
    fn the_frame_shows_the_caption_where_and_as_large_as_the_png_has_it() {
        let (mut app, _dir) = compared_spheres("viewfinder-overlays");
        app.look.export_size = ExportSize::MatchView;
        app.look.view = ViewMode::Distance;
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        assert_eq!(painted_viewfinder(&out), None, "Match view has no frame");
        let caption = app.caption().expect("compared");
        assert!(caption.starts_with("Distance — "), "{caption}");
        app.show_frame = true;
        for (png, wraps) in [
            ([1024, 768], false),
            ([2048, 1536], false),
            ([768, 2400], false),
            ([256, 1024], true),
        ] {
            app.look.export_size = ExportSize::Custom(PngSize::new(png[0], png[1]).unwrap());
            h.step(&mut app, vec![]);
            let out = h.step(&mut app, vec![]);
            let frame = painted_viewfinder(&out).expect("a fixed size has a frame");
            let (text, shown) = painted_texts(&out)
                .into_iter()
                .find(|(text, _)| text.starts_with("Distance — "))
                .expect("the caption is drawn");
            assert_eq!(
                text.contains('\n'),
                wraps,
                "{png:?}: a caption wider than the PNG wraps: {text:?}"
            );
            let on_screen = fraction_of(shown, frame);
            let in_png = caption_box_in_png(&caption, app.look.export_size, png);
            assert!(
                sides_within(on_screen, in_png, 0.01),
                "{png:?}: the caption spans {on_screen:.3?} of the frame, {in_png:.3?} of the PNG"
            );
            assert!(
                frame.contains_rect(shown),
                "{png:?}: the caption sits in the frame: {shown:?} in {frame:?}"
            );
            assert_eq!(
                painted(
                    &out,
                    "With the pointer here or on a PNG's Save button, the 3D view frames what \
                     the PNGs show; the dimmed edges are left out."
                )
                .len(),
                1
            );
        }
    }

    fn figure_readiness(app: &CompareApp) -> Result<(), Refusal> {
        let state = ExportState {
            gpu: true,
            ..app.export_state(None)
        };
        app.exports.readiness(ExportKind::Figure, &state)
    }

    #[test]
    fn figure_disabled_while_stale() {
        let gpu = render::headless_render_state();
        let (mut app, _dir) = compared_spheres("figure-stale");
        assert_eq!(
            figure_readiness(&app),
            Err(Refusal::NoView),
            "the view has not been drawn"
        );
        app.view_px = [64, 48];
        assert_eq!(figure_readiness(&app), Ok(()));
        app.request_recompare();
        assert!(app.results_stale());
        assert_eq!(figure_readiness(&app), Err(Refusal::Stale));
        if let Some(rs) = &gpu {
            assert!(app.figure_request(rs).is_none());
            assert!(app.screenshot_request(rs).is_none());
        }
        settle_recompute(&mut app);
        assert_eq!(figure_readiness(&app), Ok(()));
        if let Some(rs) = &gpu {
            assert!(app.figure_request(rs).is_some());
        }
    }

    #[test]
    fn every_export_says_why_it_cannot_be_saved_yet() {
        use ExportKind::{Csv, Figure, Png, Stl};
        let (mut app, _dir) = compared_spheres("export-refusals");
        let ready = ExportState {
            gpu: true,
            view_px: [64, 48],
            ..app.export_state(None)
        };
        let run = ready.run.clone().expect("compared");
        let reason = "the files' own coordinates are too far apart for one grid".to_string();
        let fit_failed = Run {
            comparisons: Arc::new(Comparisons {
                key: run.comparisons.key.clone(),
                fits: PerFit::from([(); 3].map(|()| Err(reason.clone()))),
                rows: Vec::new(),
            }),
            ..run
        };
        let unavailable = Refusal::FitUnavailable {
            fit: fit_failed.active,
            reason,
        };
        let fit_failed = ExportState {
            run: Some(fit_failed),
            ..ready.clone()
        };
        let idle = Exports::default();
        let mut saving = Exports::default();
        let synced = app.synced_export_state(None);
        for kind in [Csv, Stl] {
            saving.save(kind, &synced, None, FileDialogs::Answer(None), || {});
        }
        let every = |refusal: Refusal| [(); 4].map(|()| Err(refusal.clone()));
        let kinds = [Csv, Stl, Png, Figure];
        let cases = [
            ("ready", ready.clone(), &idle, [(); 4].map(|()| Ok(()))),
            (
                "not compared",
                ExportState {
                    run: None,
                    ..ready.clone()
                },
                &idle,
                every(Refusal::NotCompared),
            ),
            (
                "stale",
                ExportState {
                    stale: true,
                    ..ready.clone()
                },
                &idle,
                every(Refusal::Stale),
            ),
            (
                "fit unavailable",
                fit_failed.clone(),
                &idle,
                [
                    Ok(()),
                    Err(unavailable.clone()),
                    Err(unavailable.clone()),
                    Err(unavailable),
                ],
            ),
            (
                "view not drawn",
                ExportState {
                    view_px: [0, 0],
                    ..ready.clone()
                },
                &idle,
                [Ok(()), Ok(()), Err(Refusal::NoView), Err(Refusal::NoView)],
            ),
            (
                "no GPU",
                ExportState {
                    gpu: false,
                    ..ready.clone()
                },
                &idle,
                [Ok(()), Ok(()), Err(Refusal::NoGpu), Err(Refusal::NoGpu)],
            ),
            (
                "numbers and meshes being saved",
                ready.clone(),
                &saving,
                [Err(Refusal::Busy), Err(Refusal::Busy), Ok(()), Ok(())],
            ),
        ];
        let mut reasons: [Vec<String>; 4] = Default::default();
        for (when, state, exports, expected) in &cases {
            for ((kind, expected), reasons) in kinds.iter().zip(expected).zip(&mut reasons) {
                let readiness = exports.readiness(*kind, state);
                assert_eq!(&readiness, expected, "{kind:?} when {when}");
                reasons.extend(readiness.err().map(|refusal| refusal.to_string()));
            }
        }
        for (kind, reasons) in kinds.iter().zip(&reasons) {
            assert!(
                reasons.iter().all(|r| !r.trim().is_empty()),
                "{kind:?}: {reasons:?}"
            );
            let distinct: std::collections::HashSet<_> = reasons.iter().collect();
            assert_eq!(distinct.len(), reasons.len(), "{kind:?}: {reasons:?}");
        }
        assert!(
            fit_failed.csv().is_some() && fit_failed.stl().is_none(),
            "the numbers can be saved when the meshes cannot"
        );
    }

    #[test]
    fn saving_or_previewing_gives_the_view_its_pixels_per_point_back() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, dir) = compared_spheres("export-ppp");
        app.view_px = [64, 48];
        app.look.export_size = ExportSize::Custom(PngSize::new(400, 300).unwrap());
        let state = app.synced_export_state(Some(&rs));
        let view_ppp = 3.0;
        app.scene
            .renderer_mut()
            .expect("synced")
            .set_pixels_per_point(view_ppp);
        let ppp = |app: &CompareApp| app.scene.renderer().map(|s| s.pixels_per_point());

        let ctx = egui::Context::default();
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let gpu = app.scene.renderer_mut().map(|scene| (&rs, scene));
            app.figure_preview.ui(ui, &state, gpu);
        });
        assert!(app.figure_preview.texture().is_some(), "previewed");
        assert_eq!(ppp(&app), Some(view_ppp), "after the preview");

        for (kind, name) in [
            (ExportKind::Png, "view.png"),
            (ExportKind::Figure, "figure.png"),
        ] {
            app.dialogs = FileDialogs::Answer(Some(dir.join(name)));
            app.save(kind, &ctx, Some(&rs));
            assert_eq!(app.readiness(kind, Some(&rs)), Err(Refusal::Busy), "{name}");
            assert_eq!(ppp(&app), Some(view_ppp), "after saving {name}");
            pump_until(&mut app, Duration::from_secs(30), |a| !a.exports.any_busy());
            let status = &app.exports.status;
            assert!(
                matches!(status, Some(Outcome::Saved { .. })),
                "{name}: {status:?}"
            );
        }
    }

    #[test]
    fn a_save_draws_the_look_set_just_before_it() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, dir) = compared_spheres("save-synced");
        app.view_px = [64, 48];
        app.look.export_size = ExportSize::MatchView;
        app.reset_view();
        let plain = app.screenshot_request(&rs).expect("rendered").compose();
        app.look.surface_pattern = SurfacePattern::Checker;
        let path = dir.join("view.png");
        app.dialogs = FileDialogs::Answer(Some(path.clone()));
        app.save(ExportKind::Png, &egui::Context::default(), Some(&rs));
        pump_until(&mut app, Duration::from_secs(30), |a| !a.exports.any_busy());
        let saved = image::open(&path).unwrap().to_rgba8();
        let checker = app.screenshot_request(&rs).expect("rendered").compose();
        assert!(plain != checker, "the pattern shows");
        assert!(
            saved == checker,
            "the save drew the pattern set just before it"
        );
    }

    fn settings_file(tag: &str) -> (PathBuf, TempDir) {
        let dir = TempDir::new(tag);
        (dir.join("settings.json"), dir)
    }

    fn crosses_ready(app: &CompareApp) -> bool {
        settled(app) && app.shown().crosses().is_some()
    }

    #[test]
    fn picking_a_preset_recolours_without_recompute() {
        let (mut app, _dir) = nested_pair("preset", Vec3::new(1.0, 0.0, 0.0), 22.0);
        pump_until(&mut app, Duration::from_secs(60), crosses_ready);
        assert_eq!(app.look.palette, Palette::default());
        assert_eq!(app.preset_label(), "Default");
        let comparisons = Arc::clone(app.chain.results().comparisons.unwrap());
        let surfaces = Arc::clone(&app.chain.results().nested.unwrap().surfaces);
        let crosses = app.shown().crosses().unwrap().crosses.len();
        let gpu = render::headless_render_state();
        if let Some(rs) = &gpu {
            app.sync_gpu(rs);
        }
        let uploads = app.scene.renderer().map(|s| s.uploads());

        app.set_preset(Preset::Figure6);
        assert_eq!(app.look.palette, Preset::Figure6.palette());
        assert_eq!(app.preset_label(), "Figure 6");
        app.pump();
        assert!(settled(&app), "a preset starts no job");
        assert!(Arc::ptr_eq(
            app.chain.results().comparisons.unwrap(),
            &comparisons
        ));
        let state = app.chain.results().nested.unwrap();
        assert!(Arc::ptr_eq(&state.surfaces, &surfaces), "same surfaces");
        assert!(scene_holds_nested_meshes(&app) || gpu.is_none());
        assert_eq!(app.shown().crosses().unwrap().crosses.len(), crosses);
        assert_eq!(
            (app.look.diverging, app.look.sequential),
            (DivergingScale::RedBlue, SequentialScale::Viridis)
        );
        match &gpu {
            Some(rs) => {
                app.sync_gpu(rs);
                let scene = app.scene.renderer().unwrap();
                assert_eq!(scene.palette(), &Preset::Figure6.palette());
                assert_eq!(Some(scene.uploads()), uploads, "nothing re-uploaded");
            }
            None => eprintln!("renderer part skipped: no GPU"),
        }
    }

    #[test]
    fn editing_a_colour_shows_custom_and_saves() {
        let (path, _dir) = settings_file("settings-edit");
        let mut app = CompareApp::with_settings(Some(path.clone()));
        app.settings_debounce = Debounce::new(Duration::from_millis(300));
        app.pump();
        assert!(!path.exists(), "nothing changed, nothing saved");

        let ko = Rgb([0x12, 0x34, 0x56]);
        app.look.palette.ko = ko;
        assert_eq!(app.preset_label(), "Custom");
        assert_eq!(matching_preset(&app.look.palette), PaletteChoice::Custom);
        let edited = Instant::now();
        app.pump();
        assert!(app.settings_debounce.pending());
        let start = Instant::now();
        while !(path.exists() && load_settings(&path).ko == ko) {
            assert!(start.elapsed() < Duration::from_secs(10), "never saved");
            app.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(edited.elapsed() >= Duration::from_millis(300), "debounced");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("#123456"), "{text}");
        let saved = load_settings(&path);
        assert_eq!(saved.palette(), app.look.palette);
        assert_eq!(saved.wt, Preset::Default.palette().wt);

        app.look.diverging = DivergingScale::Spectral;
        app.look.checkerboard = true;
        app.look.nested.outline = false;
        app.look.sizes.cross_size = Size::times(0.75);
        app.pump();
        let start = Instant::now();
        while load_settings(&path).diverging != DivergingScale::Spectral {
            assert!(start.elapsed() < Duration::from_secs(10), "never saved");
            app.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
        let saved = load_settings(&path);
        assert!(saved.checker && !saved.outline && saved.show_crosses);
        assert_eq!(saved.cross_size_in_glyph_spacings, AutoOr::Set(0.75));
        assert_eq!(saved.cross_spacing_in_voxels, AutoOr::Auto);

        let mut app = CompareApp::with_settings(None);
        app.settings_debounce = Debounce::new(Duration::ZERO);
        app.look.palette.ko = ko;
        app.pump();
        app.pump();
        assert!(
            app.settings_writer.is_none(),
            "no settings path, so no writer thread"
        );
    }

    #[test]
    fn similar_colours_warn() {
        let mut app = stepped_app();
        assert_eq!(app.colour_warning(), None);
        for preset in Preset::ALL {
            app.set_preset(preset);
            assert_eq!(app.colour_warning(), None, "{}", preset.label());
        }
        app.look.palette.ko = Rgb([0x05, 0x75, 0xB0]);
        app.look.palette.wt = Rgb([0x00, 0x72, 0xB2]);
        assert_eq!(
            app.colour_warning(),
            Some("The two surface colours are hard to tell apart.")
        );
        app.look.palette.ko = app.look.palette.wt;
        assert_eq!(
            app.colour_warning(),
            Some("The two surface colours are hard to tell apart.")
        );
        assert_eq!(app.preset_label(), "Custom");
        app.pump();
        assert!(app.shown().layers().len() <= 2);
    }

    #[test]
    fn settings_load_at_start() {
        let (path, dir) = settings_file("settings-start");
        let mut saved = Settings::default();
        saved.set_palette(Preset::Figure6.palette());
        saved.checker = true;
        saved.smooth = true;
        saved.diverging = DivergingScale::PurpleOrange;
        saved.sequential = SequentialScale::Magma;
        saved.show_crosses = false;
        saved.outline = false;
        saved.cross_size_in_glyph_spacings = AutoOr::Set(0.75);
        saved.cross_spacing_in_voxels = AutoOr::Set(7.0);
        save_settings(&path, &saved).unwrap();

        let mut app = CompareApp::with_settings(Some(path.clone()));
        assert_eq!(app.look.palette, Preset::Figure6.palette());
        assert_eq!(app.preset_label(), "Figure 6");
        assert!(app.look.checkerboard && app.look.smooth_surfaces);
        assert_eq!(app.look.diverging, DivergingScale::PurpleOrange);
        assert_eq!(app.look.sequential, SequentialScale::Magma);
        assert!(!app.look.nested.show_crosses && !app.look.nested.outline);
        assert_eq!(
            (app.look.sizes.cross_size, app.look.sizes.cross_spacing),
            (Size::times(0.75), Size::times(7.0))
        );
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        app.settings_debounce = Debounce::new(Duration::ZERO);
        app.pump();
        app.pump();
        assert!(!app.settings_debounce.pending());
        assert!(app.settings_writer.is_none(), "nothing was queued to write");
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            modified
        );

        std::fs::write(&path, "{ not json").unwrap();
        let app = CompareApp::with_settings(Some(path.clone()));
        assert_eq!(app.look.palette, Palette::default());
        assert!(!app.look.checkerboard && app.look.nested.show_crosses && app.look.nested.outline);
        let app = CompareApp::with_settings(Some(dir.join("missing.json")));
        assert_eq!(app.settings(), Settings::default());
        assert_eq!(stepped_app().settings(), Settings::default());
    }

    #[test]
    fn the_orientation_toggles_are_saved_and_restored() {
        let (path, _dir) = settings_file("settings-orientation");
        let app = stepped_app();
        assert!(
            app.look.show_gizmo && app.look.export_gizmo,
            "on by default"
        );
        let saved = Settings {
            show_gizmo: false,
            export_gizmo: true,
            ..Settings::default()
        };
        save_settings(&path, &saved).unwrap();
        let mut app = CompareApp::with_settings(Some(path.clone()));
        assert!(!app.look.show_gizmo && app.look.export_gizmo);
        app.look.show_gizmo = true;
        app.look.export_gizmo = false;
        let now = app.settings();
        assert!(now.show_gizmo && !now.export_gizmo);
        app.settings_debounce = Debounce::new(Duration::ZERO);
        let start = Instant::now();
        while load_settings(&path) != now {
            assert!(start.elapsed() < Duration::from_secs(10), "never saved");
            app.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn hidden_numbers_stay_hidden_at_the_next_start() {
        let (path, dir) = settings_file("settings-numbers");
        let sphere = write_sphere(&dir, "a.stl", Vec3::ZERO, 18.0);
        let mut app = CompareApp::with_settings(Some(path.clone()));
        app.settings_debounce = Debounce::new(Duration::ZERO);
        let mut h = Harness::new();
        let out = h.step(&mut app, vec![]);
        assert!(
            painted(&out, "Numbers").is_empty(),
            "nothing to show before a surface is open"
        );
        open_alone(&mut app, Role::Wt, sphere.clone());
        let opened = (0..30).any(|_| {
            let out = h.step(&mut app, vec![]);
            painted(&out, "Numbers").len() == 1
        });
        assert!(opened, "shown once one is");
        app.show_numbers = false;
        let start = Instant::now();
        while load_settings(&path).show_numbers {
            assert!(start.elapsed() < Duration::from_secs(10), "never saved");
            h.step(&mut app, vec![]);
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut app = CompareApp::with_settings(Some(path));
        open_alone(&mut app, Role::Wt, sphere);
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        assert!(
            painted(&out, "Numbers").is_empty(),
            "the panel stays folded"
        );
        h.click(&mut app, painted(&out, "Show numbers")[0].center());
        let shown = (0..30).any(|_| {
            let out = h.step(&mut app, vec![]);
            !painted(&out, "Numbers").is_empty()
        });
        assert!(shown, "Show numbers brings it back");
    }

    #[test]
    fn a_pattern_change_is_uniform_only() {
        let (mut app, _dir) = nested_pair("pattern", Vec3::new(1.0, 0.0, 0.0), 22.0);
        pump_until(&mut app, Duration::from_secs(60), crosses_ready);
        assert_eq!(app.look.surface_pattern, SurfacePattern::None);
        assert_eq!(app.shown().pattern().kind, SurfacePattern::None);
        let comparisons = Arc::clone(app.chain.results().comparisons.unwrap());
        let surfaces = Arc::clone(&app.chain.results().nested.unwrap().surfaces);
        let gpu = render::headless_render_state();
        if let Some(rs) = &gpu {
            app.sync_gpu(rs);
        }
        let uploads = app.scene.renderer().map(|s| s.uploads());

        let changes: [fn(&mut CompareApp); 5] = [
            |a| a.look.surface_pattern = SurfacePattern::Checker,
            |a| a.look.surface_pattern = SurfacePattern::Stripes,
            |a| a.look.sizes.pattern_size = AutoOr::Set(3.0),
            |a| a.look.pattern_contrast = UnitInterval::new(0.8).unwrap(),
            |a| a.look.stripe_axis = StripeAxis::Z,
        ];
        for change in changes {
            let previous = app.shown().pattern();
            change(&mut app);
            assert_ne!(app.shown().pattern(), previous, "the drawn pattern changes");
            app.pump();
            assert!(settled(&app), "a pattern change starts no job");
            if let Some(rs) = &gpu {
                app.sync_gpu(rs);
                let scene = app.scene.renderer().unwrap();
                assert_eq!(
                    scene.pattern(),
                    app.shown().pattern(),
                    "the renderer has it"
                );
                assert_eq!(Some(scene.uploads()), uploads, "nothing re-uploaded");
            }
        }
        let p = app.shown().pattern();
        assert_eq!(
            (p.kind, p.size, p.contrast, p.axis),
            (SurfacePattern::Stripes, 3.0, 0.8, Vec3::Z)
        );
        assert!(Arc::ptr_eq(
            app.chain.results().comparisons.unwrap(),
            &comparisons
        ));
        assert!(Arc::ptr_eq(
            &app.chain.results().nested.unwrap().surfaces,
            &surfaces
        ));
        if gpu.is_none() {
            eprintln!("renderer part skipped: no GPU");
        }
    }

    #[test]
    fn the_automatic_pattern_size_and_long_axis_follow_wt() {
        let dir = TempDir::new("pattern-wt");
        let mut app = stepped_app();
        app.look.surface_pattern = SurfacePattern::Checker;
        assert_eq!(
            app.shown().pattern().kind,
            SurfacePattern::None,
            "no WT, no pattern"
        );
        let extent = |app: &CompareApp| {
            let (lo, hi) = app.chain.object(Role::Wt).unwrap().mesh.bounds().unwrap();
            (hi - lo).max_element()
        };
        let open_wt = |app: &mut CompareApp, path: PathBuf| {
            app.open(Role::Wt, path);
            let old = app.chain.object(Role::Wt).map(Arc::as_ptr);
            pump_until(app, Duration::from_secs(60), |a| {
                a.chain.object(Role::Wt).map(Arc::as_ptr) != old && settled(a)
            });
        };
        open_wt(&mut app, write_sphere(&dir, "big.stl", Vec3::ZERO, 20.0));
        let big = extent(&app);
        assert!((big - 40.0).abs() < 0.5, "{big}");
        let p = app.shown().pattern();
        assert_eq!(p.kind, SurfacePattern::Checker);
        assert!((p.size - 0.1 * big).abs() < 1e-4, "{} vs {big}", p.size);
        assert_eq!(p.contrast, 0.35);
        open_wt(&mut app, write_sphere(&dir, "small.stl", Vec3::ZERO, 10.0));
        let small = extent(&app);
        assert!((app.shown().pattern().size - 0.1 * small).abs() < 1e-4);
        app.look.sizes.pattern_size = AutoOr::Set(1e6);
        assert!((app.shown().pattern().size - small).abs() < 1e-4);
        app.look.sizes.pattern_size = AutoOr::Set(1e-6);
        assert!((app.shown().pattern().size - 0.01 * small).abs() < 1e-6);
        app.look.sizes.pattern_size = AutoOr::Set(0.5);
        assert_eq!(app.shown().pattern().size, 0.5);

        let long = dir.join("long.stl");
        let mesh =
            crate::test_support::boxy(Vec3::new(-2.0, -10.0, -3.0), Vec3::new(2.0, 10.0, 3.0), 1.0);
        write_stl_binary(&long, &mesh).unwrap();
        open_wt(&mut app, long);
        app.look.surface_pattern = SurfacePattern::Stripes;
        assert_eq!(
            app.look.stripe_axis,
            StripeAxis::WtPrincipalAxis,
            "the default"
        );
        let axis = app.shown().pattern().axis;
        assert!(axis.normalize().dot(Vec3::Y).abs() > 0.99, "{axis}");
        for (choice, want) in [
            (StripeAxis::X, Vec3::X),
            (StripeAxis::Y, Vec3::Y),
            (StripeAxis::Z, Vec3::Z),
        ] {
            app.look.stripe_axis = choice;
            assert_eq!(app.shown().pattern().axis, want);
        }
    }

    #[test]
    fn pattern_settings_load_and_save() {
        let (path, _dir) = settings_file("settings-pattern");
        let saved = Settings {
            surface_pattern: SurfacePattern::Stripes,
            pattern_size: AutoOr::Set(2.5),
            pattern_contrast: UnitInterval::new(0.7).unwrap(),
            stripe_axis: StripeAxis::X,
            ..Settings::default()
        };
        save_settings(&path, &saved).unwrap();
        let mut app = CompareApp::with_settings(Some(path.clone()));
        assert_eq!(app.look.surface_pattern, SurfacePattern::Stripes);
        assert_eq!(app.look.sizes.pattern_size, AutoOr::Set(2.5));
        assert_eq!(app.look.pattern_contrast.get(), 0.7);
        assert_eq!(app.look.stripe_axis, StripeAxis::X);
        assert_eq!(app.settings(), saved);

        app.settings_debounce = Debounce::new(Duration::ZERO);
        app.look.surface_pattern = SurfacePattern::Checker;
        app.look.sizes.pattern_size = AutoOr::Auto;
        app.look.pattern_contrast = UnitInterval::new(0.2).unwrap();
        app.look.stripe_axis = StripeAxis::WtPrincipalAxis;
        let start = Instant::now();
        while load_settings(&path).surface_pattern != SurfacePattern::Checker {
            assert!(start.elapsed() < Duration::from_secs(10), "never saved");
            app.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
        let back = load_settings(&path);
        assert_eq!(back.pattern_size, AutoOr::Auto);
        assert_eq!(back.pattern_contrast.get(), 0.2);
        assert_eq!(back.stripe_axis, StripeAxis::WtPrincipalAxis);
    }

    fn cross_points(crosses: &[Strand]) -> Vec<Vec<Vec3>> {
        crosses.iter().map(|s| s.points.clone()).collect()
    }

    #[test]
    fn crosses_follow_smoothing() {
        let (mut app, _dir) = nested_pair("crosses-smooth", Vec3::new(1.0, 0.0, 0.0), 22.0);
        pump_until(&mut app, Duration::from_secs(60), crosses_ready);
        let raw = app.shown().crosses().unwrap();
        assert!(!raw.key.smoothed, "raw crosses on the raw surface");
        assert!(!raw.crosses.is_empty());
        let raw_points = cross_points(&raw.crosses);
        let voxel = raw.key.voxel;

        app.look.smooth_surfaces = true;
        let hidden = std::cell::Cell::new(false);
        pump_until(&mut app, Duration::from_secs(60), |a| {
            let smoothed = a.shown().mesh(LayerKey::Union).is_some_and(|m| m.smoothed);
            if smoothed && a.shown().crosses().is_none() {
                assert!(!a.strand_draw().show_crosses, "stale crosses drawn");
                hidden.set(true);
            }
            smoothed && crosses_ready(a)
        });
        assert!(hidden.get(), "the raw crosses were hidden while stale");
        let smooth = app.shown().crosses().unwrap();
        assert!(smooth.key.smoothed);
        assert_ne!(
            cross_points(&smooth.crosses),
            raw_points,
            "the crosses moved with the surface"
        );
        let shown::ShownGeometry {
            geometry: mesh,
            smoothed: shown_smoothed,
        } = app.shown().mesh(LayerKey::Union).unwrap();
        assert!(shown_smoothed);
        for pair in smooth.crosses.chunks(2) {
            let centre = 0.5 * (pair[0].points[0] + pair[0].points[1]);
            let d = mesh
                .positions
                .iter()
                .zip(mesh.normals)
                .map(|(p, n)| (*p + *n * (0.25 * voxel)).distance(centre))
                .fold(f32::MAX, f32::min);
            assert!(d < 1e-3, "a cross {d} from the smoothed surface");
        }

        app.look.smooth_surfaces = false;
        assert!(app.shown().crosses().is_none());
        assert!(!app.strand_draw().show_crosses);
        pump_until(&mut app, Duration::from_secs(60), crosses_ready);
        let back = app.shown().crosses().unwrap();
        assert!(!back.key.smoothed);
        assert_eq!(cross_points(&back.crosses), raw_points);
    }

    #[test]
    fn scale_change_updates_bar_note() {
        let (mut app, _dir) = compared_spheres("bar-note");
        app.look.view = ViewMode::Distance;
        let note = |app: &CompareApp| {
            app.shown()
                .color_bar(&app.units, &app.names)
                .unwrap()
                .note
                .unwrap()
        };
        assert!(note(&app).contains("red = Surface 1 lies outside Surface 2"));
        assert_eq!(
            app.shown().color_bar(&app.units, &app.names).unwrap().lut,
            lut_diverging(DivergingScale::RedBlue)
        );

        app.look.diverging = DivergingScale::PurpleOrange;
        assert!(
            note(&app).contains("purple = Surface 1 lies outside Surface 2"),
            "{}",
            note(&app)
        );
        assert_eq!(
            app.shown().color_bar(&app.units, &app.names).unwrap().lut,
            lut_diverging(DivergingScale::PurpleOrange)
        );
        app.look.diverging = DivergingScale::BrownTeal;
        assert!(note(&app).contains("brown = Surface 1 lies outside Surface 2"));

        app.look.view = ViewMode::Thickness;
        app.look.thickness.mode = ThicknessMode::Difference;
        assert!(
            note(&app).contains("brown = Surface 1 thicker"),
            "{}",
            note(&app)
        );

        app.look.thickness.mode = ThicknessMode::Wt;
        assert!(note(&app).contains("yellow = thicker"), "{}", note(&app));
        assert_eq!(
            app.shown().color_bar(&app.units, &app.names).unwrap().lut,
            lut_sequential(SequentialScale::Viridis)
        );
        app.look.sequential = SequentialScale::Magma;
        assert!(
            note(&app).contains("pale yellow = thicker"),
            "{}",
            note(&app)
        );
        assert_eq!(
            app.shown().color_bar(&app.units, &app.names).unwrap().lut,
            lut_sequential(SequentialScale::Magma)
        );
        app.look.sequential = SequentialScale::Greys;
        assert!(note(&app).contains("black = thicker"));
    }

    #[test]
    #[ignore = "needs the example pair; run scripts/run-example-tests.sh"]
    fn user_pair_timings() {
        let Some((wt, ko)) = crate::test_support::example_pair() else {
            panic!("no pair: set PHENOMESH_PAIR_WT and PHENOMESH_PAIR_KO to a WT and a KO file");
        };
        let mut app = CompareApp::default();
        app.open(Role::Wt, wt);
        app.open(Role::Ko, ko);
        let start = Instant::now();
        while !(app.chain.results().comparisons.is_some() && settled(&app)) {
            let failed = app.chain.results().compare_error.is_some()
                || app.chain.results().voxel_error.is_some()
                || app.chain.results().file_errors.iter().any(Option::is_some);
            assert!(
                !failed && start.elapsed() < Duration::from_secs(300),
                "after {:.0?}: compare {:?}, voxel {:?}, files {:?}, busy {:?}, fits {}",
                start.elapsed(),
                app.chain.results().compare_error,
                app.chain.results().voxel_error,
                app.chain.results().file_errors,
                app.chain.busy(),
                app.chain.results().fits.is_some()
            );
            app.pump();
            std::thread::sleep(Duration::from_millis(5));
        }
        eprintln!("compared in {:.1?}", start.elapsed());

        app.look.view = ViewMode::Nested;
        let start = Instant::now();
        pump_until(&mut app, Duration::from_secs(600), |a| {
            nested_ready(a) || a.chain.results().nested_error.is_some()
        });
        let first = start.elapsed();
        assert!(
            app.chain.results().nested_error.is_none(),
            "{:?}",
            app.chain.results().nested_error
        );
        let state = app.chain.results().nested.unwrap();
        let curved = state
            .glyphs
            .strands
            .lines
            .iter()
            .filter(|s| s.curved)
            .count();
        eprintln!(
            "first Nested result in {first:.2?}: {} seeds, {} strands ({curved} curved), flow {}",
            state.glyphs.seeds.len(),
            state.glyphs.strands.lines.len(),
            match &*state.surfaces.flow {
                crate::flow::FlowOutcome::Ready(f) => format!("{} cells", f.xor_cells()),
                crate::flow::FlowOutcome::Unavailable(why) => why.clone(),
            }
        );
        assert!(
            matches!(*state.surfaces.flow, crate::flow::FlowOutcome::Ready(_)),
            "curves"
        );
        let max_gap = state.glyphs.strands.max_gap;
        let bridging =
            |s: &&Strand| s.points[0].distance(*s.points.last().unwrap()) > max_gap * (1.0 + 1e-4);
        let too_far = state.glyphs.strands.lines.iter().filter(bridging).count();
        eprintln!("{too_far} strands bridge more than the max gap {max_gap:.1}");
        assert_eq!(too_far, 0);

        let spacing = app.size(SizeOption::GlyphSpacing).unwrap();
        app.look.sizes.glyph_spacing = AutoOr::Set(2.0 * spacing);
        app.chain.set_debounce(Duration::ZERO);
        app.request_nested_rebuild();
        let start = Instant::now();
        pump_until(&mut app, Duration::from_secs(600), |a| {
            settled(a) && assert_shown_strands_current(a).is_some()
        });
        let respaced = start.elapsed();

        let max_gap = 0.5 * app.size(SizeOption::MaxGap).unwrap();
        app.look.sizes.max_gap = AutoOr::Set(max_gap);
        let start = Instant::now();
        pump_until(&mut app, Duration::from_secs(600), |a| {
            settled(a)
                && assert_shown_strands_current(a)
                    .is_some_and(|n| n.glyphs.strands.max_gap == max_gap)
        });
        let regapped = start.elapsed();
        eprintln!("spacing change in {respaced:.2?}, max gap change in {regapped:.2?}");
        assert!(first < Duration::from_secs(5), "first result {first:?}");
        assert!(respaced < Duration::from_secs(1), "spacing {respaced:?}");
        assert!(regapped < Duration::from_secs(1), "max gap {regapped:?}");
    }

    use setup_library::SaveOutcome;
    use setups::{load_setups, Changes};

    fn near(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol * a.abs().max(b.abs()).max(1e-6)
    }

    fn json_close(a: &serde_json::Value, b: &serde_json::Value, tol: f64, path: &str) {
        use serde_json::Value;
        match (a, b) {
            (Value::Number(x), Value::Number(y)) => {
                let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
                assert!(
                    (x - y).abs() <= tol * x.abs().max(y.abs()).max(1e-6),
                    "{path}: {x} vs {y}"
                );
            }
            (Value::Object(x), Value::Object(y)) => {
                let keys: Vec<_> = x.keys().collect();
                assert_eq!(keys, y.keys().collect::<Vec<_>>(), "{path}: keys");
                for k in keys {
                    json_close(&x[k], &y[k], tol, &format!("{path}.{k}"));
                }
            }
            (Value::Array(x), Value::Array(y)) => {
                assert_eq!(x.len(), y.len(), "{path}: length");
                for (i, (p, q)) in x.iter().zip(y).enumerate() {
                    json_close(p, q, tol, &format!("{path}[{i}]"));
                }
            }
            _ => assert_eq!(a, b, "{path}"),
        }
    }

    fn held(app: &CompareApp, name: &str) -> setups::Setup {
        app.setups.get(name).cloned().unwrap()
    }

    fn open_scaled_pair(app: &mut CompareApp, dir: &Path, scale: f32) {
        let a = write_sphere(dir, &format!("a{scale}.stl"), Vec3::ZERO, 20.0 * scale);
        let b = write_sphere(
            dir,
            &format!("b{scale}.stl"),
            Vec3::new(scale, 0.0, 0.0),
            22.0 * scale,
        );
        app.open(Role::Wt, a);
        app.open(Role::Ko, b);
        pump_until(app, Duration::from_secs(60), |x| {
            x.chain.results().comparisons.is_some() && settled(x)
        });
    }

    fn settle_recompute(app: &mut CompareApp) {
        app.chain.set_debounce(Duration::ZERO);
        pump_until(app, Duration::from_secs(60), |x| {
            settled(x) && !x.chain.settling()
        });
    }

    fn dress_up(app: &mut CompareApp) {
        app.set_preset(Preset::Figure6);
        app.look.palette.ko = Rgb([0x12, 0x34, 0x56]);
        app.look.diverging = DivergingScale::BrownTeal;
        app.look.sequential = SequentialScale::Cividis;
        app.look.overlay = OverlayLook {
            wt_opacity: 0.8,
            ko_opacity: 0.3,
            show_wt: false,
            show_ko: true,
        };
        app.look.nested = NestedLook {
            mode: NestedMode::SeeThrough,
            union_opacity: 0.6,
            show_crosses: false,
            outline: false,
        };
        app.look.distance.show = Role::Ko;
        app.look.distance.other_opacity = 0.4;
        app.look.thickness = ThicknessLook {
            mode: ThicknessMode::Difference,
            other_opacity: 0.2,
        };
        app.look.smooth_surfaces = true;
        app.look.checkerboard = true;
        app.look.surface_pattern = SurfacePattern::Stripes;
        app.look.pattern_contrast = UnitInterval::new(0.7).unwrap();
        app.look.stripe_axis = StripeAxis::Y;
        app.look.show_gizmo = false;
        app.look.export_gizmo = false;
        assert!(app.chain.select_fit(FitKind::Scaled));
        let default = app.chain.wt_default_voxel().unwrap();
        set_voxel_accepted(app, 1.5 * default);
        settle_recompute(app);
        let voxel = app.chain.current_voxel().unwrap();
        app.look.sizes.glyph_spacing = AutoOr::Set(9.0 * voxel);
        app.look.sizes.cross_spacing = Size::times(3.0);
        app.look.sizes.cross_size = Size::times(0.5);
        app.look.sizes.max_gap = AutoOr::Set(4.0 * app.chain.wt_wall().unwrap() as f32);
        app.look.sizes.pattern_size = AutoOr::Set(0.2 * app.shown().bases().wt_extent.unwrap().0);
        app.look.view = ViewMode::Distance;
        app.look.distance.range = Size::times(0.8);
        app.look.distance.spacing = Size::times(0.1);
        app.camera.orbit(35.0, -20.0);
        app.camera.zoom(250.0);
        app.camera.pan(20.0, -10.0, 500.0);
    }

    fn mess_up(app: &mut CompareApp) {
        app.set_preset(Preset::Grayscale);
        app.look.diverging = DivergingScale::Spectral;
        app.look.sequential = SequentialScale::Greys;
        app.look.overlay = OverlayLook::default();
        app.look.nested = NestedLook::default();
        app.look.distance.show = Role::Wt;
        app.look.distance.other_opacity = 0.0;
        app.look.thickness = ThicknessLook::default();
        app.look.smooth_surfaces = false;
        app.look.checkerboard = false;
        app.look.surface_pattern = SurfacePattern::Checker;
        app.look.pattern_contrast = UnitInterval::new(0.1).unwrap();
        app.look.stripe_axis = StripeAxis::X;
        app.look.show_gizmo = true;
        app.look.export_gizmo = true;
        assert!(app.chain.select_fit(FitKind::Rigid));
        let default = app.chain.wt_default_voxel().unwrap();
        set_voxel_accepted(app, 2.5 * default);
        app.look.sizes.glyph_spacing = AutoOr::Auto;
        app.look.sizes.cross_spacing = Size::Auto;
        app.look.sizes.cross_size = Size::Auto;
        app.look.sizes.max_gap = AutoOr::Auto;
        app.look.sizes.pattern_size = AutoOr::Auto;
        app.look.view = ViewMode::Overlay;
        app.reset_view();
        settle_recompute(app);
    }

    #[test]
    fn a_setup_round_trips_on_the_same_pair() {
        let (mut app, _dir) = compared_spheres("setup-round-trip");
        dress_up(&mut app);
        let before = app.capture_setup().expect("ready").named("Striatum figure");
        let (voxel, glyph, range, camera) = (
            app.chain.current_voxel().unwrap(),
            app.look.sizes.glyph_spacing.user().unwrap(),
            app.shown().color_bar(&app.units, &app.names).unwrap().max,
            app.camera,
        );
        assert_eq!(app.save_setup_as("Striatum figure"), SaveOutcome::Saved);
        assert_eq!(app.setups.list().len(), 1);
        mess_up(&mut app);
        assert_ne!(app.capture_setup().unwrap().named("x").wt, before.wt);

        assert_eq!(app.apply_setup("Striatum figure"), Ok(()));
        assert_eq!(
            app.setups.status(),
            Some("Applied 'Striatum figure' (sizes scaled to this region)")
        );
        assert_eq!(app.look.palette, before_palette(&before));
        assert_eq!(app.look.view, ViewMode::Distance);
        assert!(app.chain.recompare_pending(), "the voxel changed back");
        settle_recompute(&mut app);
        let after = app.capture_setup().unwrap().named("Striatum figure");
        let (a, b) = (
            serde_json::to_value(&before).unwrap(),
            serde_json::to_value(&after).unwrap(),
        );
        json_close(&a, &b, 1e-4, "setup");
        assert!(near(app.chain.current_voxel().unwrap(), voxel, 1e-5));
        assert!(app.chain.voxel().is_set());
        assert!(near(
            app.look.sizes.glyph_spacing.user().unwrap(),
            glyph,
            1e-5
        ));
        let after = app.shown().color_bar(&app.units, &app.names).unwrap().max;
        assert!(
            near(after, range, 1e-4),
            "the range survives the recompare: {after} vs {range}"
        );
        assert_eq!(app.chain.active(), FitKind::Scaled);
        assert!(
            !app.look.show_gizmo && !app.look.export_gizmo,
            "both orientation toggles come back off"
        );
        assert!((app.camera.yaw - camera.yaw).abs() < 1e-5);
        assert!((app.camera.pitch - camera.pitch).abs() < 1e-5);
        assert!(near(app.camera.distance, camera.distance, 1e-4));
        assert!((app.camera.target - camera.target).length() < 1e-3);
    }

    fn before_palette(s: &setups::Setup) -> Palette {
        Palette {
            wt: s.wt.unwrap(),
            ko: s.ko.unwrap(),
            overlap: s.overlap.unwrap(),
            lines: s.lines.unwrap(),
        }
    }

    #[test]
    fn sizes_scale_to_a_pair_twice_as_big() {
        let dir = TempDir::new("setup-scaled");
        let _ = std::fs::remove_file(dir.join("setups.json"));
        let path = dir.join("setups.json");
        let mut small = CompareApp::with_paths(None, Some(path.clone()));
        open_scaled_pair(&mut small, &dir, 1.0);
        dress_up(&mut small);
        assert_eq!(small.save_setup_as("Figure"), SaveOutcome::Saved);
        small.setups.flush();
        assert_eq!(load_setups(&path).len(), 1, "written to setups.json");

        let mut big = CompareApp::with_paths(None, Some(path.clone()));
        assert_eq!(big.setups.list().len(), 1, "loaded at start");
        open_scaled_pair(&mut big, &dir, 2.0);
        let wall_ratio = (big.chain.wt_wall().unwrap() / small.chain.wt_wall().unwrap()) as f32;
        assert!(near(wall_ratio, 2.0, 1e-3), "{wall_ratio}");
        assert_eq!(big.apply_setup("Figure"), Ok(()));
        settle_recompute(&mut big);
        let ratio = |a: f32, b: f32| b / a;
        let doubled = |name: &str, a: f32, b: f32, tol: f32| {
            assert!(near(ratio(a, b), 2.0, tol), "{name}: {a} to {b}");
        };
        doubled(
            "voxel",
            small.chain.current_voxel().unwrap(),
            big.chain.current_voxel().unwrap(),
            2e-3,
        );
        doubled(
            "max gap",
            small.look.sizes.max_gap.user().unwrap(),
            big.look.sizes.max_gap.user().unwrap(),
            2e-3,
        );
        doubled(
            "glyph spacing",
            small.look.sizes.glyph_spacing.user().unwrap(),
            big.look.sizes.glyph_spacing.user().unwrap(),
            2e-3,
        );
        doubled(
            "cross spacing",
            small.size(SizeOption::CrossSpacing).unwrap(),
            big.size(SizeOption::CrossSpacing).unwrap(),
            2e-3,
        );
        doubled(
            "pattern size",
            small.look.sizes.pattern_size.user().unwrap(),
            big.look.sizes.pattern_size.user().unwrap(),
            2e-3,
        );
        doubled(
            "camera distance",
            small.camera.distance,
            big.camera.distance,
            2e-2,
        );
        assert_eq!(big.look.palette, small.look.palette);
        assert_eq!(
            (big.look.diverging, big.look.sequential),
            (small.look.diverging, small.look.sequential)
        );
        assert_eq!(big.look.overlay, small.look.overlay);
        assert_eq!(big.look.nested, small.look.nested);
        assert_eq!(big.look.thickness, small.look.thickness);
        assert_eq!(big.look.distance.show, small.look.distance.show);
        assert_eq!(
            big.look.distance.other_opacity,
            small.look.distance.other_opacity
        );
        assert_eq!(big.look.pattern_contrast, small.look.pattern_contrast);
        assert_eq!(big.look.view, small.look.view);
        assert_eq!(big.chain.active(), small.chain.active());
        assert_eq!(
            (big.camera.yaw, big.camera.pitch),
            (small.camera.yaw, small.camera.pitch)
        );
    }

    #[test]
    fn automatic_sizes_stay_automatic() {
        let (mut app, _dir) = compared_spheres("setup-auto");
        assert_eq!(app.save_setup_as("Defaults"), SaveOutcome::Saved);
        let saved = serde_json::to_value(held(&app, "Defaults")).unwrap();
        for size in [
            "voxel",
            "glyph_spacing",
            "cross_spacing",
            "cross_size",
            "max_gap",
            "pattern_size",
            "distance_range",
            "contour_spacing",
        ] {
            assert_eq!(saved[size], "auto", "{size}");
        }
        dress_up(&mut app);
        assert_eq!(app.apply_setup("Defaults"), Ok(()));
        assert!(
            !app.chain.voxel().is_set(),
            "the voxel follows the default again"
        );
        assert_eq!(app.chain.current_voxel(), app.chain.wt_default_voxel());
        assert_eq!(
            (
                app.look.sizes.glyph_spacing,
                app.look.sizes.cross_spacing,
                app.look.sizes.cross_size
            ),
            (AutoOr::Auto, Size::Auto, Size::Auto)
        );
        assert_eq!(
            (app.look.sizes.max_gap, app.look.sizes.pattern_size),
            (AutoOr::Auto, AutoOr::Auto)
        );
        assert_eq!(app.look.view, ViewMode::Overlay);
        settle_recompute(&mut app);
        assert_eq!(
            Some(app.chain.results().comparisons.unwrap().key.voxel),
            app.chain.current_voxel()
        );
    }

    #[test]
    fn sizes_beyond_the_sliders_are_clamped() {
        let (mut app, _dir) = compared_spheres("setup-clamp");
        app.setups.put(setups::Setup {
            name: "Wild".into(),
            view: Some(ViewMode::Distance),
            voxel: Some(Size::times(100.0)),
            glyph_spacing: Some(Size::times(1000.0)),
            cross_spacing: Some(Size::times(0.001)),
            cross_size: Some(Size::times(50.0)),
            max_gap: Some(Size::times(1000.0)),
            pattern_size: Some(Size::times(1e-6)),
            distance_range: Some(Size::times(100.0)),
            contour_spacing: Some(Size::times(100.0)),
            ..setups::Setup::default()
        });
        assert_eq!(app.apply_setup("Wild"), Ok(()));
        let default = app.chain.wt_default_voxel().unwrap();
        let voxel = app.chain.current_voxel().unwrap();
        assert!(near(voxel, 4.0 * default, 1e-6), "{voxel} vs {default}");
        let glyph = app.look.sizes.glyph_spacing.user().unwrap();
        assert!(near(glyph, 40.0 * voxel, 1e-6));
        let setup_bases = Bases {
            voxel: Some(Voxel(voxel)),
            built_glyph_spacing: None,
            ..app.bases()
        };
        let resolved = |option| app.look.sizes.value(option, &setup_bases).unwrap();
        assert!(near(resolved(SizeOption::CrossSpacing), voxel, 1e-6));
        assert!(near(resolved(SizeOption::CrossSize), 2.0 * glyph, 1e-6));
        let wall = app.chain.wt_wall().unwrap() as f32;
        assert!(near(
            app.look.sizes.max_gap.user().unwrap(),
            10.0 * wall,
            1e-6
        ));
        let extent = app.shown().bases().wt_extent.unwrap().0;
        assert!(near(
            app.look.sizes.pattern_size.user().unwrap(),
            0.01 * extent,
            1e-6
        ));
        settle_recompute(&mut app);
        let extent = app.shown().scalars().unwrap().extent;
        let (_, _, range, contour) = scalar_parts(app.shown().scalar_style().unwrap());
        assert!(near(range, 2.0 * extent, 1e-6), "{range} vs {extent}");
        assert!(near(contour.unwrap(), range, 1e-6));
    }

    #[test]
    fn an_unavailable_fit_falls_back_with_the_note() {
        let dir = TempDir::new("setup-fit");
        let mut app = stepped_app();
        app.open(Role::Wt, write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0));
        app.open(
            Role::Ko,
            write_sphere(&dir, "b.stl", Vec3::splat(1e6), 22.0),
        );
        pump_until(&mut app, Duration::from_secs(60), compared_and_settled);
        let reason = app
            .chain
            .fit_unavailable(FitKind::AsExported)
            .expect("too far apart for one grid")
            .to_string();
        assert!(app.chain.select_fit(FitKind::Scaled));
        app.setups.put(setups::Setup {
            name: "Exported".into(),
            fit: Some(FitKind::AsExported),
            ..setups::Setup::default()
        });
        assert_eq!(app.apply_setup("Exported"), Ok(()));
        assert_eq!(
            app.chain.active(),
            FitKind::Rigid,
            "the first available fit"
        );
        assert_eq!(
            app.chain.results().fit_note,
            Some(format!("As exported is not available ({reason}); showing Rigid.").as_str())
        );
        app.setups.put(setups::Setup {
            fit: Some(FitKind::Scaled),
            ..held(&app, "Exported")
        });
        assert_eq!(app.apply_setup("Exported"), Ok(()));
        assert_eq!(app.chain.active(), FitKind::Scaled);
        assert!(app.chain.results().fit_note.is_none());
        app.pump();
        assert!(settled(&app), "no job started");
    }

    #[test]
    fn apply_is_disabled_until_the_pair_is_compared() {
        let dir = TempDir::new("setup-disabled");
        let mut app = stepped_app();
        app.setups.put(setups::Setup {
            name: "Figure".into(),
            wt: Some(Rgb([1, 2, 3])),
            view: Some(ViewMode::Nested),
            ..setups::Setup::default()
        });
        assert!(!app.setups_ready());
        assert_eq!(app.apply_setup("Figure"), Err(SetupRefused::NotCompared));
        assert_eq!(app.look.palette, Palette::default(), "nothing applied");
        assert_eq!(app.look.view, ViewMode::Overlay);
        assert_eq!(app.save_setup_as("New"), SaveOutcome::Refused);
        assert_eq!(app.setups.list().len(), 1);
        let a = write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0);
        app.open(Role::Wt, a);
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.chain.object(Role::Wt).is_some() && settled(x)
        });
        assert!(!app.setups_ready());
        assert_eq!(app.apply_setup("Figure"), Err(SetupRefused::NotCompared));
        assert_eq!(app.look.palette, Palette::default());
    }

    #[test]
    fn the_setups_file_is_loaded_robustly_and_written_on_change() {
        let dir = TempDir::new("setup-file");
        let path = dir.join("setups.json");
        std::fs::write(
            &path,
            r##"{"setups": [
                {"name": "Good", "wt": "#112233", "view": "thickness"},
                {"wt": "#445566"},
                {"name": "Half", "wt": "nonsense", "ko": "#778899", "pattern_contrast": 7,
                 "union_opacity": -1, "voxel": "huge", "fit": "wobbly", "camera": null}
            ]}"##,
        )
        .unwrap();
        let mut app = CompareApp::with_paths(None, Some(path.clone()));
        let names: Vec<_> = app.setups.list().iter().map(|s| s.name.clone()).collect();
        assert_eq!(names, ["Good", "Half"]);
        std::fs::write(dir.join("broken.json"), "{ nope").unwrap();
        assert!(CompareApp::with_paths(None, Some(dir.join("broken.json")))
            .setups
            .list()
            .is_empty());
        let beside = CompareApp::with_settings(Some(dir.join("settings.json")));
        assert_eq!(beside.setups.list().len(), 2);

        let dir2 = TempDir::new("setup-file-pair");
        open_scaled_pair(&mut app, &dir2, 1.0);
        let (voxel, contrast, union, fit) = (
            app.chain.current_voxel(),
            app.look.pattern_contrast,
            app.look.nested.union_opacity,
            app.chain.active(),
        );
        let wt = app.look.palette.wt;
        assert_eq!(app.apply_setup("Half"), Ok(()));
        assert_eq!(app.look.palette.wt, wt, "bad colour: current kept");
        assert_eq!(
            app.look.palette.ko,
            Rgb([0x77, 0x88, 0x99]),
            "good colour applied"
        );
        assert_eq!(
            app.look.pattern_contrast, contrast,
            "out of range: current kept"
        );
        assert_eq!(app.look.nested.union_opacity, union);
        assert_eq!(app.chain.current_voxel(), voxel);
        assert!(!app.chain.recompare_pending());
        assert_eq!(app.chain.active(), fit);

        assert_eq!(app.save_setup_as("Third"), SaveOutcome::Saved);
        app.setups.flush();
        assert_eq!(load_setups(&path), app.setups.list());
        assert_eq!(app.setups.list().len(), 3);
    }

    #[test]
    fn applying_the_same_voxel_and_fit_starts_no_recompute() {
        let (mut app, _dir) = nested_pair("setup-no-recompute", Vec3::new(1.0, 0.0, 0.0), 22.0);
        let default = app.chain.wt_default_voxel().unwrap();
        set_voxel_accepted(&mut app, 1.3 * default);
        settle_recompute(&mut app);
        let voxel = app.chain.current_voxel().unwrap();
        app.look.sizes.glyph_spacing = AutoOr::Set(7.0 * voxel);
        app.request_nested_rebuild();
        app.look.sizes.cross_size = Size::times(0.3);
        app.look.sizes.max_gap = AutoOr::Set(2.0 * app.chain.wt_wall().unwrap() as f32);
        settle_recompute(&mut app);
        pump_until(&mut app, Duration::from_secs(60), crosses_ready);
        assert!(app.shown().glyphs().is_some());
        assert_eq!(app.save_setup_as("Same"), SaveOutcome::Saved);
        app.set_preset(Preset::Grayscale);
        app.camera.zoom(400.0);
        let comparisons = Arc::clone(app.chain.results().comparisons.unwrap());
        assert_eq!(app.apply_setup("Same"), Ok(()));
        assert!(!app.chain.settling());
        for _ in 0..5 {
            app.pump();
        }
        assert!(settled(&app), "no Compare, Nested or other job");
        assert!(Arc::ptr_eq(
            app.chain.results().comparisons.unwrap(),
            &comparisons
        ));
        assert!(app.shown().glyphs().is_some(), "the strands stay current");
        assert!(app.shown().crosses().is_some(), "and the crosses");
        assert_eq!(app.look.palette, Preset::Default.palette());
    }

    #[test]
    fn undo_puts_back_what_applying_a_setup_replaced_while_the_pair_stays() {
        let (mut app, dir) = compared_spheres("setup-undo");
        assert_eq!(app.undoable_setup(), None, "nothing applied yet");
        let (look, camera, fit) = (app.look, app.camera, app.chain.active());
        let voxel = app.chain.voxel_setting();
        app.set_preset(Preset::Grayscale);
        app.camera.zoom(400.0);
        assert_eq!(app.save_setup_as("Grey"), SaveOutcome::Saved);
        app.look = look;
        app.camera = camera;
        assert_eq!(app.apply_setup("Grey"), Ok(()));
        assert_ne!(app.look, look);
        assert_eq!(app.undoable_setup(), Some("Grey"));

        assert_eq!(app.undo_setup(), Ok(()));
        assert_eq!(app.look, look);
        assert_eq!(app.camera, camera);
        assert_eq!(app.chain.active(), fit);
        assert_eq!(app.chain.voxel_setting(), voxel);
        assert_eq!(app.undoable_setup(), None, "one step back only");
        assert_eq!(app.undo_setup(), Err(SetupRefused::NothingToUndo));

        assert_eq!(app.apply_setup("Grey"), Ok(()));
        app.open(Role::Ko, write_sphere(&dir, "other.stl", Vec3::X, 21.0));
        pump_until(&mut app, Duration::from_secs(60), |a| {
            a.chain
                .object(Role::Ko)
                .is_some_and(|o| o.path.ends_with("other.stl"))
        });
        assert_eq!(
            app.undoable_setup(),
            None,
            "another pair has nothing to undo"
        );
        assert_eq!(app.undo_setup(), Err(SetupRefused::PairChanged));
    }

    #[test]
    fn applying_a_setup_reports_what_it_changed() {
        let (mut app, _dir) = compared_spheres("setup-changes");
        assert_eq!(app.save_setup_as("Now"), SaveOutcome::Saved);
        let now = held(&app, "Now");
        app.setups.put(setups::Setup {
            name: "Sparser glyphs".into(),
            glyph_spacing: Some(Size::times(9.0)),
            ..now.clone()
        });
        app.setups.put(setups::Setup {
            name: "Coarser voxel".into(),
            voxel: Some(Size::times(1.25)),
            ..now
        });
        assert_eq!(app.apply_named_setup("Now"), Some(Changes::default()));
        assert_eq!(
            app.apply_named_setup("Sparser glyphs"),
            Some(Changes {
                recompare: false,
                rebuild_glyphs: true
            })
        );
        assert_eq!(
            app.apply_named_setup("Coarser voxel"),
            Some(Changes {
                recompare: true,
                rebuild_glyphs: false
            }),
            "comparing again builds new glyphs too"
        );
        assert_eq!(app.apply_named_setup("Missing"), None);
    }

    #[test]
    fn the_app_asks_for_what_a_setup_changed() {
        let (mut app, _dir) = compared_spheres("setup-requests");
        assert_eq!(app.save_setup_as("Now"), SaveOutcome::Saved);
        let now = held(&app, "Now");
        app.setups.put(setups::Setup {
            name: "Sparser glyphs".into(),
            glyph_spacing: Some(Size::times(9.0)),
            ..now
        });
        assert_eq!(app.apply_setup("Sparser glyphs"), Ok(()));
        assert!(app.chain.settling() && !app.chain.recompare_pending());
        assert_eq!(app.apply_setup("Missing"), Err(SetupRefused::NoSuchSetup));
    }

    #[test]
    fn a_setup_brings_back_the_glyphs_drawn_after_the_voxel_was_halved() {
        let (mut app, _dir) = nested_pair("setup-glyph-cap", Vec3::new(1.0, 0.0, 0.0), 22.0);
        let voxel = app.chain.current_voxel().unwrap();
        app.look.sizes.glyph_spacing = AutoOr::Set(40.0 * voxel);
        set_voxel_accepted(&mut app, 0.5 * voxel);
        let glyphs_drawn = |app: &mut CompareApp| {
            settle_recompute(app);
            pump_until(app, Duration::from_secs(60), |a| {
                settled(a) && a.shown().glyphs().is_some()
            });
            app.shown().glyphs().unwrap().spacing
        };
        let drawn = glyphs_drawn(&mut app);
        assert_eq!(app.save_setup_as("Fine"), SaveOutcome::Saved);
        assert_eq!(app.apply_setup("Fine"), Ok(()));
        assert_eq!(glyphs_drawn(&mut app), drawn, "the same glyphs");
    }

    fn distance_scale(app: &mut CompareApp) -> (f32, Option<f32>, f32) {
        let (_, _, range, contour) = scalar_parts(app.shown().scalar_style().unwrap());
        (range, contour, app.shown().scalars().unwrap().extent)
    }

    #[test]
    fn a_set_distance_range_follows_the_data_through_side_view_fit_and_voxel_changes() {
        let (mut app, _dir) = compared_spheres("distance-range-kept");
        app.look.view = ViewMode::Distance;
        app.look.distance.range = Size::times(0.5);
        app.look.distance.spacing = Size::times(0.1);
        type Change = fn(&mut CompareApp);
        let changes: [(&str, Change); 4] = [
            ("shown surface", |a| a.look.distance.show = Role::Ko),
            ("view", |a| {
                a.look.view = ViewMode::Overlay;
                assert!(a.shown().color_bar(&a.units, &a.names).is_none());
                a.look.view = ViewMode::Distance;
            }),
            ("fit", |a| assert!(a.chain.select_fit(FitKind::AsExported))),
            ("voxel", |a| {
                let default = a.chain.wt_default_voxel().unwrap();
                set_voxel_accepted(a, 2.0 * default);
                settle_recompute(a);
            }),
        ];
        for (what, change) in changes {
            change(&mut app);
            let (range, contour, extent) = distance_scale(&mut app);
            assert_eq!(
                (range, contour),
                (0.5 * extent, Some(0.1 * extent)),
                "{what}"
            );
        }
        let (ko_range, _, ko_extent) = distance_scale(&mut app);
        app.look.distance.show = Role::Wt;
        let (wt_range, _, wt_extent) = distance_scale(&mut app);
        assert!(wt_extent != ko_extent && wt_range != ko_range);
    }

    fn distance_setup_needing_recompare(app: &mut CompareApp) {
        app.look.view = ViewMode::Distance;
        app.look.distance.range = Size::times(0.8);
        assert_eq!(app.save_setup_as("Distance"), SaveOutcome::Saved);
        let default = app.chain.wt_default_voxel().unwrap();
        set_voxel_accepted(app, 2.0 * default);
        settle_recompute(app);
        assert_eq!(app.apply_setup("Distance"), Ok(()));
        assert!(app.chain.recompare_pending());
    }

    #[test]
    fn a_new_pair_starts_with_an_automatic_distance_range() {
        let (mut app, dir) = compared_spheres("setup-pending-view");
        distance_setup_needing_recompare(&mut app);
        app.look.view = ViewMode::Overlay;
        settle_recompute(&mut app);
        open_scaled_pair(&mut app, &dir, 2.0);
        app.look.view = ViewMode::Distance;
        let (range, _, extent) = distance_scale(&mut app);
        assert_eq!(range, extent, "the new pair starts automatic");

        let (mut app, dir2) = compared_spheres("setup-pending-open");
        distance_setup_needing_recompare(&mut app);
        app.look.view = ViewMode::Overlay;
        open_scaled_pair(&mut app, &dir2, 2.0);
        app.look.view = ViewMode::Distance;
        let (range, _, extent) = distance_scale(&mut app);
        assert_eq!(range, extent);
    }

    #[test]
    fn a_setup_from_another_view_leaves_the_distance_range_automatic() {
        let (mut app, _dir) = compared_spheres("setup-other-view");
        app.look.view = ViewMode::Overlay;
        assert_eq!(app.save_setup_as("Plain"), SaveOutcome::Saved);
        assert_eq!(held(&app, "Plain").distance_range, Some(Size::Auto));
        app.look.view = ViewMode::Distance;
        app.look.distance.range = Size::times(0.5);
        assert_eq!(app.apply_setup("Plain"), Ok(()));
        app.look.view = ViewMode::Distance;
        let (range, _, extent) = distance_scale(&mut app);
        assert_eq!(range, extent);
    }

    #[test]
    fn an_overwrite_saves_the_state_when_it_is_confirmed() {
        let (mut app, _dir) = compared_spheres("setup-overwrite");
        assert_eq!(app.save_setup_as("A"), SaveOutcome::Saved);
        app.look.palette.wt = Rgb([1, 1, 1]);
        assert_eq!(app.save_setup_as("A"), SaveOutcome::AskReplace);
        app.answer_setup_confirm(true);
        assert_eq!(held(&app, "A").wt, Some(Rgb([1, 1, 1])), "replaced");
        assert_eq!(app.setups.list().len(), 1);

        app.request_setup_update("A");
        app.look.palette.wt = Rgb([2, 2, 2]);
        app.answer_setup_confirm(true);
        assert_eq!(
            held(&app, "A").wt,
            Some(Rgb([2, 2, 2])),
            "the state when answered"
        );
        assert_eq!(app.setups.status(), Some("Saved 'A'."));
    }

    #[test]
    fn saving_waits_for_settled_results_and_says_why() {
        let (mut app, dir) = compared_spheres("setup-stale-save");
        assert_eq!(app.save_setup_as("A"), SaveOutcome::Saved);
        let saved = held(&app, "A");
        app.request_setup_update("A");
        let default = app.chain.wt_default_voxel().unwrap();
        set_voxel_accepted(&mut app, 2.0 * default);
        assert!(app.results_stale());
        assert_eq!(app.setup_save_blocked(), Some(setups::RESULTS_UPDATING));
        app.look.palette.wt = Rgb([3, 3, 3]);
        app.answer_setup_confirm(true);
        assert_eq!(held(&app, "A"), saved, "not overwritten");
        let updating = format!("Not saved: {}.", setups::RESULTS_UPDATING);
        assert_eq!(app.setups.status(), Some(updating.as_str()));
        assert_eq!(app.save_setup_as("New"), SaveOutcome::Refused);
        assert_eq!(app.setups.status(), Some(updating.as_str()));
        app.request_setup_update("A");
        assert!(app.setups.confirm().is_none(), "Update does not even ask");
        assert!(app
            .setups
            .status()
            .unwrap()
            .starts_with("Not updated: Wait"));
        settle_recompute(&mut app);
        assert_eq!(app.save_setup_as("A"), SaveOutcome::AskReplace);
        app.open(Role::Ko, write_sphere(&dir, "c.stl", Vec3::ZERO, 21.0));
        pump_until(&mut app, Duration::from_secs(60), |a| {
            a.chain.results().comparisons.is_none()
        });
        app.answer_setup_confirm(true);
        assert_eq!(held(&app, "A"), saved);
        let missing = format!("Not saved: {}.", setups::NEEDS_COMPARED_PAIR);
        assert_eq!(app.setups.status(), Some(missing.as_str()));
        assert_eq!(app.setups.list().len(), 1);
    }

    #[test]
    fn apply_is_disabled_while_the_first_comparison_runs() {
        let dir = TempDir::new("setup-running");
        let mut app = stepped_app();
        app.setups.put(setups::Setup {
            name: "Figure".into(),
            wt: Some(Rgb([1, 2, 3])),
            ..setups::Setup::default()
        });
        app.open(Role::Wt, write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0));
        app.open(Role::Ko, write_sphere(&dir, "b.stl", Vec3::X, 22.0));
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.chain.object(Role::Wt).is_some() && x.chain.object(Role::Ko).is_some()
        });
        assert!(
            app.chain.results().comparisons.is_none(),
            "aligning and comparing"
        );
        assert!(!app.chain.busy().is_empty());
        assert!(!app.setups_ready());
        assert_eq!(app.apply_setup("Figure"), Err(SetupRefused::NotCompared));
        assert_eq!(app.look.palette, Palette::default(), "nothing applied");
        assert!(app.setup_save_blocked().is_some());
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.chain.results().comparisons.is_some() && settled(x)
        });
        assert_eq!(app.apply_setup("Figure"), Ok(()));
        assert_eq!(app.look.palette.wt, Rgb([1, 2, 3]));
    }

    const HARNESS_WINDOW: egui::Vec2 = egui::vec2(1600.0, 3000.0);

    const MOST_FRAMES_TO_SETTLE: usize = 600;

    fn asks_for_the_next_frame(out: &egui::FullOutput) -> bool {
        out.viewport_output
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|viewport| viewport.repaint_delay.is_zero())
    }

    struct Harness {
        ctx: egui::Context,
        frame: eframe::Frame,
        time: f64,
        window: egui::Vec2,
    }

    impl Harness {
        fn new() -> Self {
            Self::sized(HARNESS_WINDOW)
        }

        fn sized(window: egui::Vec2) -> Self {
            let ctx = egui::Context::default();
            // Shortcuts read "Ctrl+O" here on every host; a Mac would otherwise name them "⌘O".
            ctx.set_os(egui::os::OperatingSystem::Nix);
            theme::install(&ctx);
            Self {
                ctx,
                frame: eframe::Frame::_new_kittest(),
                time: 0.0,
                window,
            }
        }

        fn step(&mut self, app: &mut CompareApp, events: Vec<egui::Event>) -> egui::FullOutput {
            self.step_with(
                app,
                egui::RawInput {
                    events,
                    ..Default::default()
                },
            )
        }

        fn step_with(&mut self, app: &mut CompareApp, input: egui::RawInput) -> egui::FullOutput {
            use eframe::App as _;
            self.time += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.window)),
                time: Some(self.time),
                ..input
            };
            app.chain.run_started();
            let frame = &mut self.frame;
            self.ctx.run_ui(input, |ui| {
                app.logic(ui.ctx(), frame);
                app.ui(ui, frame);
            })
        }

        fn click_right_of(&mut self, app: &mut CompareApp, rect: egui::Rect) {
            self.click(app, rect.right_center() + egui::vec2(20.0, 0.0));
        }

        fn click(&mut self, app: &mut CompareApp, at: egui::Pos2) {
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.step(app, vec![egui::Event::PointerMoved(at), button(true)]);
            self.step(app, vec![button(false)]);
        }

        fn drag(&mut self, app: &mut CompareApp, from: egui::Pos2, to: egui::Pos2) {
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.step(app, vec![egui::Event::PointerMoved(from)]);
            self.step(app, vec![button(from, true)]);
            let nudge = from + egui::vec2((to.x - from.x).signum() * 10.0, 0.0);
            self.step(app, vec![egui::Event::PointerMoved(nudge)]);
            self.step(app, vec![egui::Event::PointerMoved(to)]);
            self.step(app, vec![button(to, false)]);
            self.step(app, vec![]);
        }

        fn open_group(&mut self, app: &mut CompareApp, title: &str) {
            let out = self.step(app, vec![]);
            let found = painted(&out, title);
            assert_eq!(found.len(), 1, "{title}: {found:?}");
            self.click(app, found[0].center());
            self.settle(app);
        }

        fn settle(&mut self, app: &mut CompareApp) {
            for _ in 0..MOST_FRAMES_TO_SETTLE {
                if !asks_for_the_next_frame(&self.step(app, vec![])) {
                    return;
                }
            }
            panic!("the window still moves after {MOST_FRAMES_TO_SETTLE} frames");
        }

        fn drop_files(&mut self, app: &mut CompareApp, paths: &[&Path]) -> egui::FullOutput {
            let dropped_files = paths
                .iter()
                .map(|p| egui::DroppedFile {
                    path: Some(p.to_path_buf()),
                    ..Default::default()
                })
                .collect();
            self.step_with(
                app,
                egui::RawInput {
                    dropped_files,
                    ..Default::default()
                },
            )
        }

        fn hover_files(
            &mut self,
            app: &mut CompareApp,
            paths: &[Option<&Path>],
        ) -> egui::FullOutput {
            let hovered_files: Vec<egui::HoveredFile> = paths
                .iter()
                .map(|p| egui::HoveredFile {
                    path: p.map(Path::to_path_buf),
                    ..Default::default()
                })
                .collect();
            let held = || egui::RawInput {
                hovered_files: hovered_files.clone(),
                ..Default::default()
            };
            self.step_with(app, held());
            self.step_with(app, held())
        }

        fn press(&mut self, app: &mut CompareApp, modifiers: egui::Modifiers, key: egui::Key) {
            let event = |pressed| egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            };
            let mut down = vec![event(true)];
            let name = key.symbol_or_name();
            if modifiers.is_none() && name.chars().count() == 1 {
                down.push(egui::Event::Text(name.to_lowercase()));
            }
            self.step(app, down);
            self.step(app, vec![event(false)]);
        }

        fn hover(&mut self, app: &mut CompareApp, at: egui::Pos2) -> egui::FullOutput {
            self.step(app, vec![egui::Event::PointerMoved(at)]);
            for _ in 0..60 {
                self.step(app, vec![]);
            }
            self.step(app, vec![])
        }

        fn type_text(
            &mut self,
            app: &mut CompareApp,
            text: &str,
            mut before: impl FnMut(&mut CompareApp, usize),
        ) {
            for (i, c) in text.chars().enumerate() {
                before(app, i);
                self.step(app, vec![egui::Event::Text(c.to_string())]);
            }
        }
    }

    fn painted_ends(out: &egui::FullOutput, start: &str, end: &str) -> Vec<egui::Rect> {
        painted_texts(out)
            .into_iter()
            .filter(|(t, _)| t.starts_with(start) && t.ends_with(end))
            .map(|(_, r)| r)
            .collect()
    }

    fn painted(out: &egui::FullOutput, text: &str) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str, found: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == text => {
                    found.push(t.visual_bounding_rect());
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, text, found)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, text, &mut found);
        }
        found.sort_by(|a, b| a.top().total_cmp(&b.top()));
        found
    }

    fn painted_texts(out: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
        fn walk(shape: &egui::Shape, found: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(t) if !t.galley.text().trim().is_empty() => {
                    found.push((t.galley.text().to_string(), t.visual_bounding_rect()));
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, found)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, &mut found);
        }
        found
    }

    fn status_coloured_texts(out: &egui::FullOutput) -> Vec<(String, egui::Color32)> {
        fn walk(shape: &egui::Shape, found: &mut Vec<(String, egui::Color32)>) {
            match shape {
                egui::Shape::Text(t) => {
                    for section in &t.galley.job.sections {
                        let colour = section.format.color;
                        if [ERROR_COLOR, WARN_COLOR, theme::VIEW_ERROR, theme::VIEW_WARN]
                            .contains(&colour)
                        {
                            found.push((t.galley.text().to_string(), colour));
                        }
                    }
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, found)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, &mut found);
        }
        found
    }

    fn leftmost(out: &egui::FullOutput, text: &str) -> egui::Rect {
        painted(out, text)
            .into_iter()
            .min_by(|a, b| a.left().total_cmp(&b.left()))
            .unwrap_or_else(|| panic!("{text:?} is not on screen"))
    }

    fn nth_from_top(out: &egui::FullOutput, text: &str, nth: usize) -> egui::Rect {
        let mut found = painted(out, text);
        found.sort_by(|a, b| a.top().total_cmp(&b.top()));
        *found
            .get(nth)
            .unwrap_or_else(|| panic!("{text:?} is not on screen {} times", nth + 1))
    }

    /// Ctrl as the window reports it on Linux and Windows.
    const CTRL: egui::Modifiers = egui::Modifiers::CTRL.plus(egui::Modifiers::COMMAND);
    const CTRL_SHIFT: egui::Modifiers = CTRL.plus(egui::Modifiers::SHIFT);
    const NO_KEYS: egui::Modifiers = egui::Modifiers::NONE;

    #[test]
    fn no_shortcut_comes_after_an_earlier_one_its_keys_also_match() {
        for (i, (earlier, first)) in SHORTCUTS.iter().enumerate() {
            for (later, second) in &SHORTCUTS[i + 1..] {
                assert!(
                    later.logical_key != earlier.logical_key
                        || !later.modifiers.matches_logically(earlier.modifiers),
                    "{second:?} can never fire: its keys run {first:?}, listed before it"
                );
            }
        }
    }

    #[test]
    fn number_keys_switch_views_and_r_resets_the_camera() {
        let mut empty = stepped_app();
        let mut h = Harness::new();
        h.step(&mut empty, vec![]);
        h.press(&mut empty, NO_KEYS, egui::Key::Num2);
        assert_eq!(
            empty.look.view,
            ViewMode::Overlay,
            "Distance needs a compared pair"
        );

        let (mut app, _dir) = compared_spheres("shortcut-views");
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        for (key, view) in [
            (egui::Key::Num2, ViewMode::Distance),
            (egui::Key::Num3, ViewMode::Nested),
            (egui::Key::Num4, ViewMode::Thickness),
            (egui::Key::Num1, ViewMode::Overlay),
        ] {
            h.press(&mut app, NO_KEYS, key);
            assert_eq!(app.look.view, view, "{key:?}");
        }

        app.camera.orbit(40.0, 15.0);
        let out = h.step(&mut app, vec![]);
        h.click(&mut app, leftmost(&out, "Camera").center());
        let out = h.step(&mut app, vec![]);
        h.click(&mut app, leftmost(&out, "Reset view").center());
        let reset = app.camera;
        app.camera.orbit(40.0, 15.0);
        assert_ne!(app.camera, reset);
        h.press(&mut app, NO_KEYS, egui::Key::R);
        assert_eq!(app.camera, reset, "R does what Reset view does");
    }

    #[test]
    fn f_toggles_the_frame_and_ctrl_shift_c_and_m_save_the_numbers_and_meshes() {
        let (mut app, dir) = compared_spheres("shortcut-frame-saves");
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        app.look.export_size = ExportSize::MatchView;
        h.press(&mut app, NO_KEYS, egui::Key::F);
        assert!(!app.show_frame, "Match view has no frame to show");
        app.look.export_size = ExportSize::Custom(PngSize::new(800, 800).unwrap());
        h.press(&mut app, NO_KEYS, egui::Key::F);
        assert!(app.show_frame, "F shows the frame");
        let out = h.step(&mut app, vec![]);
        assert!(painted_viewfinder(&out).is_some(), "and the view draws it");
        h.press(&mut app, NO_KEYS, egui::Key::F);
        assert!(!app.show_frame, "F again hides it");

        for (key, kind, base) in [
            (egui::Key::C, ExportKind::Csv, "numbers"),
            (egui::Key::M, ExportKind::Stl, "meshes"),
        ] {
            app.dialogs = FileDialogs::Answer(Some(dir.join(base)));
            app.exports.status = None;
            h.press(&mut app, CTRL.plus(egui::Modifiers::SHIFT), key);
            pump_until(&mut app, Duration::from_secs(60), |a| !a.exports.any_busy());
            let status = &app.exports.status;
            assert!(
                matches!(status, Some(Outcome::Saved { .. })),
                "{kind:?}: {status:?}"
            );
        }
        assert!(dir.join("numbers.csv").exists());
    }

    #[test]
    fn the_fit_switch_on_the_view_bar_makes_its_fit_active() {
        let (mut app, _dir) = compared_spheres("bar-fit-switch");
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        let bar_top = painted(&out, "Help")[0].top();
        let scaled = painted(&out, FitKind::Scaled.label())
            .into_iter()
            .filter(|r| (r.top() - bar_top).abs() < 60.0)
            .min_by(|a, b| a.left().total_cmp(&b.left()))
            .expect("the bar's Scaled button");
        h.click(&mut app, scaled.center());
        assert_eq!(app.chain.active(), FitKind::Scaled);
    }

    #[test]
    fn alt_numbers_and_the_comparison_headers_switch_the_fit_n_hides_numbers_shift_s_swaps() {
        let (mut app, _dir) = compared_spheres("shortcut-fits");
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        h.press(&mut app, egui::Modifiers::ALT, egui::Key::Num2);
        assert_eq!(app.chain.active(), FitKind::ALL[1], "Alt+2");
        assert_eq!(app.look.view, ViewMode::Overlay, "and not the second view");
        h.press(&mut app, egui::Modifiers::ALT, egui::Key::Num1);
        assert_eq!(app.chain.active(), FitKind::ALL[0], "Alt+1");

        let out = h.step(&mut app, vec![]);
        let header = nth_from_top(&out, FitKind::ALL[1].label(), 0);
        h.click(&mut app, header.center());
        assert_eq!(
            app.chain.active(),
            FitKind::ALL[1],
            "a header picks its fit"
        );

        h.press(&mut app, NO_KEYS, egui::Key::N);
        assert!(!app.show_numbers, "N hides Numbers");
        h.press(&mut app, NO_KEYS, egui::Key::N);
        assert!(app.show_numbers, "and shows it again");

        let wt = app.chain.object(Role::Wt).unwrap().path.clone();
        h.press(&mut app, NO_KEYS, egui::Key::S);
        assert_eq!(
            app.chain.object(Role::Wt).unwrap().path,
            wt,
            "a bare S swaps nothing"
        );
        h.press(&mut app, egui::Modifiers::SHIFT, egui::Key::S);
        assert_ne!(
            app.chain.object(Role::Wt).map(|o| o.path.clone()),
            Some(wt),
            "Shift+S swaps"
        );
    }

    #[test]
    fn c_hides_the_controls_once_a_surface_is_open_and_their_button_brings_them_back() {
        let mut app = stepped_app();
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        h.press(&mut app, NO_KEYS, egui::Key::C);
        assert!(app.show_controls, "with nothing open, Files stays");

        let (mut app, dir) = compared_spheres("controls-toggle");
        let mut h = Harness::new();
        let out = h.step(&mut app, vec![]);
        assert!(!painted(&out, "Alignment").is_empty());
        h.press(&mut app, NO_KEYS, egui::Key::C);
        assert!(!app.show_controls, "C hides the controls");
        for _ in 0..30 {
            h.step(&mut app, vec![]);
        }
        let out = h.step(&mut app, vec![]);
        assert!(painted(&out, "Alignment").is_empty(), "and they are gone");
        h.click(&mut app, painted(&out, "Show controls")[0].center());
        assert!(app.show_controls, "their button brings them back");

        h.press(&mut app, NO_KEYS, egui::Key::C);
        assert!(!app.show_controls);
        let bad = dir.join("broken.stl");
        std::fs::write(&bad, b"not a mesh").unwrap();
        app.open(Role::Ko, bad);
        pump_until(&mut app, Duration::from_secs(30), |a| {
            a.chain.results().file_errors[Role::Ko].is_some()
        });
        h.step(&mut app, vec![]);
        assert!(
            app.show_controls,
            "a file error brings them back to say why"
        );
    }

    #[test]
    fn the_method_window_opens_from_the_start_screen_and_from_the_bar() {
        let mut app = stepped_app();
        let mut h = Harness::new();
        let out = h.step(&mut app, vec![]);
        h.click(&mut app, painted(&out, METHOD_TITLE)[0].center());
        assert!(app.show_method, "the start screen opens it");
        let out = h.step(&mut app, vec![]);
        let reference = app.names.fill("{2} is moved onto {1}, the reference");
        assert!(
            painted_texts(&out)
                .iter()
                .any(|(t, _)| t.contains(&reference)),
            "it says which surface is the reference"
        );

        let (mut app, _dir) = compared_spheres("method-window");
        let mut h = Harness::new();
        let out = h.step(&mut app, vec![]);
        h.click(&mut app, painted(&out, "Help")[0].center());
        let out = h.step(&mut app, vec![]);
        let item = format!("{METHOD_TITLE}…");
        let keys = h.ctx.format_shortcut(&SHORTCUTS[0].0);
        assert!(!painted(&out, &keys).is_empty(), "the menu lists the keys");
        h.click(&mut app, painted(&out, &item)[0].center());
        assert!(app.show_method, "and opens the method window");
        h.step(&mut app, vec![]);
        h.press(&mut app, NO_KEYS, egui::Key::Num2);
        assert_eq!(
            app.look.view,
            ViewMode::Overlay,
            "keys do not act behind it"
        );
        h.press(&mut app, NO_KEYS, egui::Key::Escape);
        assert!(!app.show_method, "Escape closes it");
    }

    #[test]
    fn the_user_manual_opens_from_the_start_screen_from_help_and_with_f1() {
        let mut app = stepped_app();
        let mut h = Harness::new();
        let out = h.step(&mut app, vec![]);
        h.click(&mut app, painted(&out, manual::TITLE)[0].center());
        assert!(app.show_manual, "the start screen opens it");
        h.settle(&mut app);
        let out = h.step(&mut app, vec![]);
        assert_eq!(
            painted(&out, "Try the example first").len(),
            1,
            "it shows the manual's text"
        );
        assert_eq!(
            painted(&out, "Phenomesh user manual").len(),
            0,
            "the window's title stands in for the file's"
        );
        for (text, _) in painted_texts(&out) {
            assert!(!text.contains("**"), "no Markdown marks: {text:?}");
        }
        h.press(&mut app, NO_KEYS, egui::Key::F1);
        assert!(!app.show_manual, "F1 hides it");
        h.press(&mut app, NO_KEYS, egui::Key::F1);
        assert!(app.show_manual, "and shows it again");

        let (mut app, _dir) = compared_spheres("manual-window");
        let mut h = Harness::new();
        let out = h.step(&mut app, vec![]);
        h.click(&mut app, painted(&out, "Help")[0].center());
        let out = h.step(&mut app, vec![]);
        let item = format!("{}…", manual::TITLE);
        h.click(&mut app, painted(&out, &item)[0].center());
        assert!(app.show_manual, "Help opens it");
        h.step(&mut app, vec![]);
        h.press(&mut app, NO_KEYS, egui::Key::Num2);
        assert_eq!(
            app.look.view,
            ViewMode::Distance,
            "the keys still act while it is open"
        );
        for _ in 0..40 {
            h.step(&mut app, vec![]);
        }
        let out = h.step(&mut app, vec![]);
        h.click(&mut app, painted(&out, "Close")[0].center());
        assert!(
            !app.show_manual,
            "Close, at the right of its title, closes it"
        );
    }

    fn manual_rect(h: &Harness) -> egui::Rect {
        egui::containers::panel::PanelState::load(&h.ctx, egui::Id::new("manual_panel"))
            .expect("the manual is laid out")
            .rect
    }

    #[test]
    fn the_user_manual_is_a_panel_beside_the_3d_view_and_numbers_makes_way_in_a_narrow_window() {
        let view_of = |app: &CompareApp| app.view_size[0];
        let (mut app, _dir) = compared_spheres("manual-panel");
        let mut h = Harness::sized(egui::vec2(1600.0, 1000.0));
        for _ in 0..5 {
            h.step(&mut app, vec![]);
        }
        let before = view_of(&app);
        app.show_manual = true;
        for _ in 0..40 {
            h.step(&mut app, vec![]);
        }
        let out = h.step(&mut app, vec![]);
        let manual = manual_rect(&h);
        assert_eq!(manual.right(), 1600.0, "at the window's right edge");
        assert!(
            (manual.width() - manual::DEFAULT_WIDTH).abs() < 1.0,
            "{manual:?}"
        );
        assert!(
            (before - view_of(&app) - manual.width()).abs() < 2.0,
            "its width comes off the 3D view: {before} then {}",
            view_of(&app)
        );
        assert_eq!(painted(&out, "Numbers").len(), 1, "Numbers stays open");
        assert!(painted(&out, MANUAL_NUMBERS_ASIDE).is_empty());

        let (mut app, _dir) = compared_spheres("manual-panel-small");
        let mut h = Harness::sized(egui::Vec2::from(MIN_WINDOW_SIZE));
        for _ in 0..5 {
            h.step(&mut app, vec![]);
        }
        app.show_manual = true;
        for _ in 0..40 {
            h.step(&mut app, vec![]);
        }
        let out = h.step(&mut app, vec![]);
        assert!(painted(&out, "Numbers").is_empty(), "Numbers makes way");
        assert_eq!(
            painted(&out, MANUAL_NUMBERS_ASIDE).len(),
            1,
            "and it says so"
        );
        assert!(app.show_numbers, "the choice to show Numbers is kept");
        assert!(
            view_of(&app) >= VIEW_MIN_BESIDE_MANUAL,
            "the view keeps its room: {}",
            view_of(&app)
        );
        app.show_manual = false;
        for _ in 0..40 {
            h.step(&mut app, vec![]);
        }
        let out = h.step(&mut app, vec![]);
        assert_eq!(painted(&out, "Numbers").len(), 1, "and comes back");
    }

    #[test]
    fn the_manuals_contents_go_to_a_section() {
        let mut app = stepped_app();
        let mut h = Harness::sized(egui::vec2(1280.0, 720.0));
        app.show_manual = true;
        for _ in 0..40 {
            h.step(&mut app, vec![]);
        }
        let out = h.step(&mut app, vec![]);
        assert!(
            painted(&out, "Keys").is_empty(),
            "the last sections start below the fold"
        );
        h.click(&mut app, painted(&out, "Contents")[0].center());
        for _ in 0..5 {
            h.step(&mut app, vec![]);
        }
        let out = h.step(&mut app, vec![]);
        let sections: Vec<&str> = manual::headings().collect();
        assert!(sections.len() >= 8, "{sections:?}");
        for section in &sections {
            assert!(
                !painted(&out, section).is_empty(),
                "the list names {section:?}"
            );
        }
        let keys = painted(&out, "Keys");
        h.click(&mut app, keys.last().unwrap().center());
        for _ in 0..40 {
            h.step(&mut app, vec![]);
        }
        let out = h.step(&mut app, vec![]);
        let panel = manual_rect(&h);
        let heading = painted(&out, "Keys");
        assert_eq!(heading.len(), 1, "the list has closed");
        assert!(
            heading[0].top() - panel.top() < 120.0,
            "the section is at the top of the panel: {:?} in {panel:?}",
            heading[0]
        );
        assert_eq!(
            painted(&out, "Ctrl+O").len(),
            1,
            "its table, in this system's key names"
        );
    }

    #[test]
    fn the_user_manual_scrolls_and_resizes_without_touching_the_3d_view() {
        let (mut app, _dir) = compared_spheres("manual-scroll");
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let wheel = |h: &mut Harness, app: &mut CompareApp, at: egui::Pos2| {
            h.step(app, vec![egui::Event::PointerMoved(at)]);
            let wheel = egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Page,
                delta: egui::vec2(0.0, -50.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            };
            h.step(app, vec![wheel]);
            for _ in 0..30 {
                h.step(app, vec![]);
            }
        };
        app.show_manual = true;
        for _ in 0..40 {
            h.step(&mut app, vec![]);
        }
        let panel = manual_rect(&h);
        assert!(
            (panel.width() - manual::DEFAULT_WIDTH).abs() < 1.0,
            "it opens at its width: {panel:?}"
        );
        for _ in 0..30 {
            h.step(&mut app, vec![]);
        }
        assert_eq!(manual_rect(&h), panel, "and holds that size and place");

        let distance = app.camera.distance;
        wheel(&mut h, &mut app, panel.center());
        let out = h.step(&mut app, vec![]);
        assert!(
            painted(&out, "Try the example first").is_empty(),
            "the wheel scrolls the manual"
        );
        assert_eq!(
            app.camera.distance, distance,
            "and leaves the 3D view beside it alone"
        );
        let numbers =
            egui::containers::panel::PanelState::load(&h.ctx, egui::Id::new("numbers_panel"))
                .expect("Numbers is open")
                .rect;
        wheel(
            &mut h,
            &mut app,
            numbers.left_center() - egui::vec2(120.0, 0.0),
        );
        assert_ne!(app.camera.distance, distance, "the view zooms beside it");

        let grip = panel.left_center();
        h.drag(&mut app, grip, grip + egui::vec2(60.0, 0.0));
        for _ in 0..5 {
            h.step(&mut app, vec![]);
        }
        let narrow = manual_rect(&h);
        assert!(
            (panel.width() - narrow.width() - 60.0).abs() < 4.0,
            "it is 60 pt narrower: {panel:?} then {narrow:?}"
        );
        let out = h.step(&mut app, vec![]);
        let inside: Vec<_> = painted_texts(&out)
            .into_iter()
            .filter(|(_, r)| narrow.contains(r.center()))
            .collect();
        assert!(inside.len() > 5, "the manual's text is in the panel");
        for (text, r) in inside {
            assert!(
                r.right() <= narrow.right() && r.left() >= narrow.left(),
                "{text:?} stays inside the panel: {r:?} in {narrow:?}"
            );
        }
    }

    #[test]
    fn the_help_menu_fits_the_smallest_window_and_scrolls_to_its_last_key() {
        let (mut app, _dir) = compared_spheres("help-small");
        let window = egui::Vec2::from(MIN_WINDOW_SIZE);
        let mut h = Harness::sized(window);
        let out = h.step(&mut app, vec![]);
        h.click(&mut app, painted(&out, "Help")[0].center());
        h.settle(&mut app);
        let out = h.step(&mut app, vec![]);
        let item = painted(&out, &format!("{}…", manual::TITLE));
        assert_eq!(item.len(), 1, "the manual is the menu's first item");
        assert!(
            item[0].top() >= 0.0,
            "and the menu starts inside the window"
        );
        let last = Command::ToggleManual.describe(&app.names);
        assert_eq!(
            KEY_LIST_ORDER.last(),
            Some(&Command::ToggleManual),
            "the manual's key ends the list"
        );
        assert!(
            painted(&out, &last).is_empty(),
            "the window is too short for the whole list"
        );

        let over_list = painted(&out, MOUSE[0].1)[0].center();
        h.step(&mut app, vec![egui::Event::PointerMoved(over_list)]);
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Page,
            delta: egui::vec2(0.0, -50.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        };
        h.step(&mut app, vec![wheel]);
        for _ in 0..30 {
            h.step(&mut app, vec![]);
        }
        let out = h.step(&mut app, vec![]);
        let found = painted(&out, &last);
        assert_eq!(found.len(), 1, "the list scrolls to its last key");
        assert!(
            found[0].bottom() <= window.y,
            "inside the window: {found:?}"
        );
        assert_eq!(
            painted(&out, &format!("{}…", manual::TITLE)).len(),
            1,
            "while the menu's items stay in place above the list"
        );
    }

    #[test]
    fn a_surface_renamed_in_its_field_is_renamed_everywhere_and_saved() {
        let (mut app, _dir) = compared_spheres("surface-names");
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        h.click(&mut app, leftmost(&out, "Surface 2").center());
        h.press(&mut app, CTRL, egui::Key::A);
        h.type_text(&mut app, "Mutant ", |_, _| {});
        assert_eq!(
            app.names.of(Role::Ko),
            "Mutant",
            "labels follow as it is typed"
        );
        app.camera.orbit(40.0, 15.0);
        let orbited = app.camera;
        h.press(&mut app, NO_KEYS, egui::Key::Num2);
        h.press(&mut app, NO_KEYS, egui::Key::R);
        assert_eq!(app.look.view, ViewMode::Overlay, "2 is typed, not a switch");
        assert_eq!(app.camera, orbited, "R is typed, not a reset");
        assert_eq!(app.names.of(Role::Ko), "Mutant 2r");
        h.press(&mut app, NO_KEYS, egui::Key::Backspace);
        h.press(&mut app, NO_KEYS, egui::Key::Backspace);
        let out = h.step(&mut app, vec![]);
        assert_eq!(
            painted(&out, "Mutant ").len(),
            1,
            "the field keeps the space typed"
        );
        h.press(&mut app, NO_KEYS, egui::Key::Enter);

        app.look.view = ViewMode::Distance;
        app.look.distance.show = Role::Ko;
        let out = h.step(&mut app, vec![]);
        assert_eq!(
            painted(&out, "Mutant").len(),
            3,
            "field, Numbers heading, Show on"
        );
        assert_eq!(
            painted(&out, "On Mutant, as the Distance view shows it.").len(),
            1,
            "Largest differences says which surface, and does not choose it again"
        );
        assert!(
            painted(&out, "Mutant ").is_empty(),
            "cleaned once the field is left"
        );
        assert_eq!(
            app.caption().as_deref(),
            Some("Distance — Mutant to Surface 1 · Rigid fit")
        );
        assert_eq!(
            app.settings().surface_names,
            SurfaceNames::new("Surface 1", "Mutant")
        );

        app.names.set(Role::Ko, "Cre⁺");
        let out = h.step(&mut app, vec![]);
        let cannot = Status::Warning("Figures cannot print ⁺".to_string()).text();
        assert_eq!(painted(&out, &cannot).len(), 1);

        app.names.set(Role::Wt, "cre⁺");
        let out = h.step(&mut app, vec![]);
        let warning = Status::Warning(SAME_NAMES_WARNING.to_string()).text();
        assert_eq!(painted(&out, &warning).len(), 1);
    }

    #[test]
    fn buttons_name_their_shortcut_on_hover() {
        let (mut app, _dir) = compared_spheres("shortcut-hover");
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        for (button, nth, hover) in [
            (
                "Open…",
                0,
                "You can also drop the file on the window\nShortcut: Ctrl+O",
            ),
            (
                "Open…",
                1,
                "You can also drop the file on the window\nShortcut: Ctrl+Shift+O",
            ),
            ("Overlay", 0, "Shortcut: 1"),
            ("Thickness", 0, "Shortcut: 4"),
        ] {
            let shown = h.hover(&mut app, nth_from_top(&out, button, nth).center());
            assert_eq!(painted(&shown, hover).len(), 1, "{button} {nth}");
        }
        for (button, keys) in [
            ("Frame", "Shortcut: F"),
            ("Scaled", "Shortcut: Alt+2"),
            ("Save numbers…", "Shortcut: Ctrl+Shift+C"),
        ] {
            let shown = h.hover(&mut app, leftmost(&out, button).center());
            assert!(
                painted_texts(&shown).iter().any(|(t, _)| t.ends_with(keys)),
                "{button} names {keys}"
            );
        }
    }

    #[test]
    fn greyed_out_buttons_still_name_their_shortcut() {
        let dir = TempDir::new("greyed-out");
        let mut app = stepped_app();
        open_alone(
            &mut app,
            Role::Ko,
            write_sphere(&dir, "b.stl", Vec3::ZERO, 18.0),
        );
        app.dialog_open[Role::Wt] = true;
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        let not_ready = "Needs both surfaces open, aligned and compared, with no job running";
        for (button, hover) in [
            (
                "Open…",
                "Its file dialog is already open\nShortcut: Ctrl+O".to_string(),
            ),
            ("Save 3D view…", format!("{not_ready}\nShortcut: Ctrl+E")),
            (
                "Save figure panel…",
                format!("{not_ready}\nShortcut: Ctrl+Shift+E"),
            ),
        ] {
            let shown = h.hover(&mut app, leftmost(&out, button).center());
            assert_eq!(painted(&shown, &hover).len(), 1, "{button}");
        }
        assert!(
            painted(&out, "Distance").is_empty(),
            "the view switch waits in the 3D view's toolbar for a surface"
        );
    }

    #[test]
    fn slider_boxes_write_lengths_as_the_readouts_do_and_take_typed_values() {
        let (mut app, _dir) = compared_spheres("slider-notation");
        app.look.view = ViewMode::Distance;
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        let default = app.shown().scalars().map_or(0.0, |s| s.extent);
        let range_now = |app: &CompareApp| app.look.distance.in_units(default).0.or(default);
        let length = |v: f32| notation::number(f64::from(v), Unit::Length);
        let range_box = painted(&out, &length(range_now(&app)));
        assert_eq!(range_box.len(), 1, "the Range box");

        let typed = format!("{:.7}", 0.712_345_6 * default);
        h.click(&mut app, range_box[0].center());
        h.type_text(&mut app, &typed, |_, _| {});
        h.press(&mut app, NO_KEYS, egui::Key::Enter);
        let range = range_now(&app);
        assert!(
            (f64::from(range) - typed.parse::<f64>().unwrap()).abs() < 1e-5,
            "typed {typed}, got {range}"
        );
        let out = h.step(&mut app, vec![]);
        assert_eq!(
            painted(&out, &length(range)).len(),
            1,
            "4 significant figures"
        );
        assert!(painted(&out, &typed).is_empty(), "not the digits typed");
        let spacing = length(range / 5.0);
        assert_eq!(painted(&out, &spacing).len(), 1, "the automatic spacing");
        assert_eq!(painted(&out, "0.00").len(), 1, "an opacity at 2 decimals");
    }

    #[test]
    fn delete_sits_apart_from_update_and_asks_first() {
        let (mut app, _dir) = compared_spheres("setup-delete-apart");
        assert_eq!(app.save_setup_as("A"), SaveOutcome::Saved);
        app.setups.select(Some("A".into()));
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        h.open_group(&mut app, "Setups");
        let out = h.step(&mut app, vec![]);
        let [update, rename, delete] = ["Update", "Rename…", "Delete…"].map(|b| {
            let found = painted(&out, b);
            assert_eq!(found.len(), 1, "{b}");
            found[0]
        });
        assert!(update.right() < rename.left(), "Update, then Rename…");
        let picker = painted(&out, "A")[0];
        assert!(
            delete.bottom() < update.top() && delete.left() > picker.right(),
            "Delete… sits beside the setup it deletes, a row away from Update"
        );

        h.click(&mut app, delete.center());
        let out = h.step(&mut app, vec![]);
        assert_eq!(painted(&out, "Warning: Delete 'A'?").len(), 1);
        h.click(&mut app, painted(&out, "Cancel")[0].center());
        assert_eq!(app.setups.list().len(), 1, "Cancel keeps it");
        h.click(&mut app, delete.center());
        let out = h.step(&mut app, vec![]);
        h.click(&mut app, painted(&out, "Delete")[0].center());
        assert!(
            app.setups.list().is_empty(),
            "the button named Delete deletes"
        );
    }

    #[test]
    fn the_spectral_scale_says_it_is_not_uniform_and_stays_selectable() {
        let dir = TempDir::new("spectral");
        let mut app = stepped_app();
        open_alone(
            &mut app,
            Role::Ko,
            write_sphere(&dir, "b.stl", Vec3::ZERO, 18.0),
        );
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        h.open_group(&mut app, "Colours");
        let out = h.step(&mut app, vec![]);
        h.click(&mut app, painted(&out, "Red–Blue")[0].center());
        let out = h.step(&mut app, vec![]);
        let item = painted(&out, "Spectral (not uniform)");
        assert_eq!(item.len(), 1, "the menu names the caveat");
        let shown = h.hover(&mut app, item[0].center());
        let caveat = DivergingScale::Spectral.caveat().unwrap();
        assert_eq!(painted(&shown, caveat).len(), 1, "and explains it on hover");
        h.click(&mut app, item[0].center());
        assert_eq!(app.look.diverging, DivergingScale::Spectral);
    }

    fn reach_in_the_png(app: &CompareApp) -> f32 {
        let [w, h] = app.framing_size();
        let view_proj = app.camera.proj(w / h) * app.camera.view();
        let ko_model = app.chain.ko_model().expect("an aligned pair");
        let shown = app.chain.shown();
        let wt = shown[Role::Wt].unwrap().mesh.positions.iter().copied();
        let ko = shown[Role::Ko]
            .unwrap()
            .mesh
            .positions
            .iter()
            .map(|&p| ko_model.transform_point3(p));
        wt.chain(ko)
            .map(|p| {
                let clip = view_proj * p.extend(1.0);
                (clip.x / clip.w).abs().max((clip.y / clip.w).abs())
            })
            .fold(0.0, f32::max)
    }

    #[test]
    fn an_opened_pair_fills_the_picture_and_stays_framed_until_the_camera_is_moved() {
        let (mut app, _dir) = compared_spheres("tight-framing");
        let mut h = Harness::new();
        for _ in 0..3 {
            h.step(&mut app, vec![]);
        }
        let filled = |app: &CompareApp, what: &str| {
            let reach = reach_in_the_png(app);
            assert!(
                (0.85..=0.88).contains(&reach),
                "{what}: the surfaces reach {reach} of the way to the picture's edge"
            );
        };
        filled(&app, "opened");
        app.look.export_size = ExportSize::Custom(PngSize::new(900, 300).unwrap());
        h.step(&mut app, vec![]);
        filled(&app, "a wide PNG");
        app.view_from(Axis::PosY);
        filled(&app, "from an axis");
        app.camera.zoom(200.0);
        let zoomed = app.camera.distance;
        app.look.export_size = ExportSize::default();
        h.step(&mut app, vec![]);
        app.view_from(Axis::PosX);
        h.step(&mut app, vec![]);
        assert_eq!(app.camera.distance, zoomed, "a zoomed view keeps its zoom");
        h.press(&mut app, NO_KEYS, egui::Key::R);
        filled(&app, "reset");
        app.camera.orbit(120.0, 40.0);
        app.camera.zoom(-300.0);
        let turned = (app.camera.yaw, app.camera.pitch);
        app.fit_camera();
        filled(&app, "fitted");
        assert_eq!((app.camera.yaw, app.camera.pitch), turned);
    }

    #[test]
    fn the_arrows_turn_and_move_the_view_and_plus_and_minus_zoom_it() {
        let (mut app, _dir) = compared_spheres("camera-keys");
        let mut h = Harness::new();
        for _ in 0..3 {
            h.step(&mut app, vec![]);
        }
        let mut want = app.camera;
        h.press(&mut app, NO_KEYS, egui::Key::ArrowRight);
        want.orbit_degrees(15.0, 0.0);
        assert_eq!(
            app.camera, want,
            "an arrow turns it as a drag that way would"
        );
        h.press(&mut app, egui::Modifiers::SHIFT, egui::Key::ArrowUp);
        want.orbit_degrees(0.0, -5.0);
        assert_eq!(app.camera, want, "with Shift, by less");
        h.press(&mut app, egui::Modifiers::ALT, egui::Key::ArrowLeft);
        assert!(
            app.camera.target != want.target
                && (app.camera.yaw, app.camera.pitch, app.camera.distance)
                    == (want.yaw, want.pitch, want.distance),
            "with Alt it moves, and does not turn"
        );
        let moved = app.camera;
        h.press(&mut app, NO_KEYS, egui::Key::Plus);
        assert!(app.camera.distance < moved.distance, "+ zooms in");
        h.press(&mut app, NO_KEYS, egui::Key::Minus);
        assert!(
            (app.camera.distance - moved.distance).abs() < 1e-3 * moved.distance,
            "- zooms back out"
        );
        let out = h.step(&mut app, vec![]);
        let help = painted(&out, "Help");
        h.click(&mut app, help[0].center());
        let out = h.step(&mut app, vec![]);
        assert_eq!(painted(&out, "Arrows").len(), 1, "Help lists the keys");
        assert_eq!(painted(&out, "Turn the 3D view").len(), 1);
    }

    #[test]
    fn shortcut_keys_type_into_a_focused_field_instead() {
        let (mut app, _dir) = compared_spheres("shortcut-typing");
        app.units = "um".into();
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        h.open_group(&mut app, "Units: um");
        let out = h.step(&mut app, vec![]);
        let field = painted(&out, "um");
        assert_eq!(field.len(), 1, "the units field");
        h.click_right_of(&mut app, field[0]);
        app.camera.orbit(40.0, 15.0);
        let orbited = app.camera;
        h.press(&mut app, NO_KEYS, egui::Key::Num2);
        h.press(&mut app, NO_KEYS, egui::Key::R);
        assert_eq!(app.units, "um2r");
        assert_eq!(app.look.view, ViewMode::Overlay);
        h.press(&mut app, NO_KEYS, egui::Key::ArrowLeft);
        h.press(&mut app, NO_KEYS, egui::Key::Minus);
        assert_eq!(app.camera, orbited);
        h.press(&mut app, NO_KEYS, egui::Key::Escape);
        h.press(&mut app, NO_KEYS, egui::Key::Num2);
        assert_eq!(
            app.look.view,
            ViewMode::Distance,
            "out of the field, 2 switches"
        );

        let out = h.step(&mut app, vec![]);
        let rotate_x = painted_texts(&out)
            .into_iter()
            .find(|(text, _)| text == "0.0")
            .expect("the nudge's X rotation, the first number box")
            .1;
        h.click(&mut app, rotate_x.center());
        h.press(&mut app, NO_KEYS, egui::Key::Num3);
        h.press(&mut app, NO_KEYS, egui::Key::Num1);
        assert_eq!(app.look.view, ViewMode::Distance);
        h.press(&mut app, NO_KEYS, egui::Key::Enter);
        assert_eq!(
            app.chain.nudge(FitKind::Rigid).rot_deg[0],
            31.0,
            "typed into the number box"
        );
        h.press(&mut app, NO_KEYS, egui::Key::Num3);
        assert_eq!(
            app.look.view,
            ViewMode::Nested,
            "out of the box, 3 switches"
        );
    }

    #[test]
    fn ctrl_o_opens_wt_and_ctrl_shift_o_opens_ko() {
        let dir = TempDir::new("shortcut-open");
        let a = write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0);
        let b = write_sphere(&dir, "b.stl", Vec3::new(1.0, 0.0, 0.0), 22.0);
        let mut app = stepped_app();
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        app.dialogs = FileDialogs::Answer(Some(b.clone()));
        h.press(&mut app, CTRL_SHIFT, egui::Key::O);
        pump_until(&mut app, Duration::from_secs(30), |x| {
            x.chain.object(Role::Ko).is_some() && settled(x)
        });
        assert_eq!(app.chain.object(Role::Ko).unwrap().path, b);
        assert!(
            app.chain.object(Role::Wt).is_none(),
            "Ctrl+Shift+O is not Ctrl+O"
        );

        app.dialogs = FileDialogs::Answer(Some(a.clone()));
        h.press(&mut app, CTRL, egui::Key::O);
        pump_until(&mut app, Duration::from_secs(30), |x| {
            x.chain.object(Role::Wt).is_some() && settled(x)
        });
        assert_eq!(app.chain.object(Role::Wt).unwrap().path, a);
        assert_eq!(app.chain.object(Role::Ko).unwrap().path, b);
    }

    #[test]
    fn ctrl_e_saves_the_3d_view_and_ctrl_shift_e_the_figure_panel() {
        let Some(rs) = render::headless_render_state() else {
            return;
        };
        let (mut app, dir) = compared_spheres("shortcut-save");
        app.look.export_size = ExportSize::Custom(PngSize::new(512, 384).unwrap());
        let mut h = Harness::new();
        h.frame.wgpu_render_state = Some(rs);
        h.step(&mut app, vec![]);
        h.step(&mut app, vec![]);
        let save = |app: &mut CompareApp, h: &mut Harness, keys, name: &str| {
            let path = dir.join(name);
            app.dialogs = FileDialogs::Answer(Some(path.clone()));
            h.press(app, keys, egui::Key::E);
            pump_until(app, Duration::from_secs(30), |x| !x.exports.any_busy());
            assert!(
                matches!(app.exports.status, Some(Outcome::Saved { .. })),
                "{name}: {:?}",
                app.exports.status
            );
            image::image_dimensions(&path).unwrap()
        };
        assert_eq!(save(&mut app, &mut h, CTRL, "view.png"), (512, 384));
        let [w, h_px] = export::figure_layout([512, 384]).canvas;
        assert_eq!(save(&mut app, &mut h, CTRL_SHIFT, "figure.png"), (w, h_px));
    }

    fn painted_texture(out: &egui::FullOutput, texture: egui::TextureId) -> Option<egui::Color32> {
        fn walk(shape: &egui::Shape, texture: egui::TextureId) -> Option<egui::Color32> {
            match shape {
                egui::Shape::Rect(r) if r.fill_texture_id() == texture => Some(r.fill),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, texture)),
                _ => None,
            }
        }
        out.shapes.iter().find_map(|c| walk(&c.shape, texture))
    }

    fn uploads(out: &egui::FullOutput, texture: egui::TextureId) -> Vec<egui::ColorImage> {
        let set = out.textures_delta.set.iter();
        set.filter(|(id, _)| *id == texture)
            .map(|(_, delta)| match &delta.image {
                egui::ImageData::Color(image) => (**image).clone(),
            })
            .collect()
    }

    fn shrunk(figure: &image::RgbaImage, size: [usize; 2]) -> egui::ColorImage {
        let small = image::imageops::thumbnail(figure, size[0] as u32, size[1] as u32);
        egui::ColorImage::from_rgba_unmultiplied(size, small.as_raw())
    }

    fn preview_texture(app: &CompareApp) -> egui::TextureId {
        app.figure_preview.texture().expect("a preview")
    }

    #[test]
    fn the_figure_preview_shows_the_saved_figure_shrunk_and_redraws_only_on_a_change() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, dir) = compared_spheres("figure-preview");
        app.look.export_size = ExportSize::Custom(PngSize::new(512, 384).unwrap());
        let mut h = Harness::new();
        h.frame.wgpu_render_state = Some(rs);
        let closed: Vec<_> = (0..3).map(|_| h.step(&mut app, vec![])).collect();
        let font = egui::TextureId::default();
        assert!(
            closed
                .iter()
                .all(|f| f.textures_delta.set.iter().all(|(id, _)| *id == font)),
            "closed, it draws nothing"
        );

        let at = painted(&closed[2], "Figure panel preview")[0].center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut frames = vec![
            h.step(&mut app, vec![egui::Event::PointerMoved(at), button(true)]),
            h.step(&mut app, vec![button(false)]),
        ];
        frames.extend((0..30).map(|_| h.step(&mut app, vec![])));
        let texture = preview_texture(&app);
        let drawn: Vec<_> = frames.iter().flat_map(|f| uploads(f, texture)).collect();
        assert_eq!(drawn.len(), 1, "drawn once when opened, not every frame");
        let shown = &drawn[0];
        assert_eq!(
            painted_texture(frames.last().unwrap(), texture),
            Some(egui::Color32::WHITE),
            "shown, undimmed"
        );

        let path = dir.join("figure.png");
        app.dialogs = FileDialogs::Answer(Some(path.clone()));
        h.press(&mut app, CTRL_SHIFT, egui::Key::E);
        pump_until(&mut app, Duration::from_secs(30), |x| !x.exports.any_busy());
        let saved = image::open(&path).unwrap().to_rgba8();
        let [w, h_px] = shown.size;
        assert!(w < saved.width() as usize, "shrunk: {w} px wide");
        let aspect = saved.height() as f32 / saved.width() as f32;
        assert!(
            (h_px as f32 - w as f32 * aspect).abs() <= 1.0,
            "{w} × {h_px}"
        );
        assert!(
            *shown == shrunk(&saved, shown.size),
            "the saved figure, shrunk"
        );

        let quiet: Vec<_> = (0..20)
            .map(|i| {
                let at = egui::pos2(60.0 + 10.0 * i as f32, 400.0);
                h.step(&mut app, vec![egui::Event::PointerMoved(at)])
            })
            .collect();
        assert!(
            quiet.iter().all(|f| uploads(f, texture).is_empty()),
            "nothing changed, nothing redrawn"
        );

        app.camera.orbit(40.0, 0.0);
        let moved = h.step(&mut app, vec![]);
        assert!(
            uploads(&moved, texture).is_empty(),
            "not while it may still move"
        );
        assert_eq!(
            painted_texture(&moved, texture),
            Some(STALE_PREVIEW_TINT),
            "dimmed meanwhile"
        );
        std::thread::sleep(app.figure_preview.settle);
        let held = h.step(&mut app, vec![]);
        assert_eq!(uploads(&held, texture).len(), 1, "redrawn once it held");
        assert_eq!(painted_texture(&held, texture), Some(egui::Color32::WHITE));

        let nudge = Nudge {
            rot_deg: [0.0; 3],
            shift: [2.0, 0.0, 0.0],
        };
        app.set_nudge(app.chain.active(), nudge);
        let comparing = h.step(&mut app, vec![]);
        assert_eq!(
            painted_texture(&comparing, texture),
            Some(STALE_PREVIEW_TINT)
        );
        let why = "Waits until the results shown are up to date";
        assert_eq!(painted(&comparing, why).len(), 1, "it says why it waits");
    }

    #[test]
    fn the_figure_preview_follows_every_input_of_the_figure() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, _dir) = compared_spheres("figure-preview-inputs");
        app.look.export_size = ExportSize::Custom(PngSize::new(400, 300).unwrap());
        app.figure_preview.settle = Duration::ZERO;
        let mut h = Harness::new();
        h.frame.wgpu_render_state = Some(rs.clone());
        h.step(&mut app, vec![]);
        h.open_group(&mut app, "Figure panel preview");
        let texture = preview_texture(&app);
        let mut figure_before = app.figure_request(&rs).expect("rendered").compose();
        type Change = Box<dyn Fn(&mut CompareApp)>;
        let changes: [(&str, Change); 13] = [
            ("camera", Box::new(|a| a.camera.orbit(0.0, 30.0))),
            (
                "palette",
                Box::new(|a| a.look.palette.ko = Rgb([20, 200, 60])),
            ),
            ("checkerboard", Box::new(|a| a.look.checkerboard = true)),
            ("orientation", Box::new(|a| a.look.export_gizmo = false)),
            (
                "pattern",
                Box::new(|a| a.look.surface_pattern = SurfacePattern::Stripes),
            ),
            ("view", Box::new(|a| a.look.view = ViewMode::Distance)),
            (
                "colour map",
                Box::new(|a| a.look.diverging = DivergingScale::PurpleGreen),
            ),
            ("units", Box::new(|a| a.units = "mm".into())),
            (
                "fit",
                Box::new(|a| {
                    a.chain.select_fit(FitKind::Scaled);
                }),
            ),
            (
                "nudge",
                Box::new(|a| {
                    let nudge = Nudge {
                        rot_deg: [0.0, 0.0, 20.0],
                        shift: [3.0, 0.0, 0.0],
                    };
                    a.set_nudge(FitKind::Scaled, nudge);
                    a.chain.set_debounce(Duration::ZERO);
                }),
            ),
            ("smoothing", Box::new(|a| a.look.smooth_surfaces = true)),
            (
                "PNG size",
                Box::new(|a| {
                    a.look.export_size = ExportSize::Custom(PngSize::new(300, 300).unwrap())
                }),
            ),
            ("nested view", Box::new(|a| a.look.view = ViewMode::Nested)),
        ];
        for (name, change) in changes {
            change(&mut app);
            app.pump();
            pump_until(&mut app, Duration::from_secs(60), |a| {
                settled(a)
                    && !a.chain.recompare_pending()
                    && (a.look.view != ViewMode::Nested || nested_ready(a))
            });
            let mut drawn = Vec::new();
            for _ in 0..10 {
                let out = h.step(&mut app, vec![]);
                drawn.extend(uploads(&out, texture));
                if !drawn.is_empty() && painted_texture(&out, texture) == Some(egui::Color32::WHITE)
                {
                    break;
                }
            }
            let figure = app.figure_request(&rs).expect(name).compose();
            assert!(figure != figure_before, "{name} changes the figure");
            let shown = drawn
                .last()
                .unwrap_or_else(|| panic!("{name}: not redrawn"));
            assert!(
                *shown == shrunk(&figure, shown.size),
                "{name}: the preview shows the figure as it would be saved now"
            );
            figure_before = figure;
        }
    }

    #[test]
    fn try_the_example_opens_two_whole_brains_named_wt_and_ko() {
        let dir = TempDir::new("example-open");
        let mut app = stepped_app();
        app.example_dir = Some(dir.to_path_buf());
        let mut h = Harness::new();
        let out = h.step(&mut app, vec![]);
        let button = painted(&out, "Try the example");
        assert_eq!(button.len(), 1, "once, on the start screen: {button:?}");
        assert!(
            painted(&out, "Reopen last pair").is_empty(),
            "nothing to reopen yet"
        );
        h.click(&mut app, button[0].center());
        pump_until(&mut app, Duration::from_secs(120), compared_and_settled);
        assert_eq!(
            app.chain.object(Role::Wt).unwrap().path,
            dir.join("WT_2").join("animal.obj")
        );
        assert_eq!(
            app.chain.object(Role::Ko).unwrap().path,
            dir.join("KO_7").join("animal.obj")
        );
        assert_eq!(app.names, SurfaceNames::new("WT", "KO"));
        let results = app.chain.results();
        let rigid = results
            .comparisons
            .as_ref()
            .unwrap()
            .fit(FitKind::Rigid)
            .unwrap();
        assert!(
            rigid.dice > 0.5 && rigid.dice < 1.0,
            "two similar brains: {}",
            rigid.dice
        );
    }

    #[test]
    fn a_dropped_folder_compares_its_animals_groups_set_the_reference_and_open_names_the_pair() {
        let dir = TempDir::new("folder-window");
        for (name, r) in [("KO_1", 22.0), ("WT_1", 20.0), ("WT_2", 20.5)] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            write_sphere(&dir, &format!("{name}/animal.stl"), Vec3::ZERO, r);
        }
        let mut app = stepped_app();
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        h.drop_files(&mut app, &[&dir]);
        let idle = |x: &mut CompareApp| {
            let start = Instant::now();
            let run = x.folder_run.as_mut().expect("the folder is being compared");
            while {
                run.poll();
                run.running()
            } {
                assert!(start.elapsed() < Duration::from_secs(60), "timed out");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        idle(&mut app);
        let out = h.step(&mut app, vec![]);
        assert_eq!(
            painted(
                &out,
                "3 pairs of 3 animals, each aligned with the Rigid fit."
            )
            .len(),
            1
        );

        let chip = |out: &egui::FullOutput, label: &str| painted(out, label)[0].center();
        h.click(&mut app, chip(&out, "WT_1"));
        let out = h.step(&mut app, vec![]);
        h.click(&mut app, chip(&out, "KO_1"));
        let out = h.step(&mut app, vec![]);
        h.click(&mut app, chip(&out, "KO_1"));
        let run = app.folder_run.as_ref().unwrap();
        assert_eq!(run.groups, [Some(Group::Two), Some(Group::One), None]);
        idle(&mut app);
        let rows = app.folder_run.as_ref().unwrap().rows();
        assert_eq!(
            (rows[0].first, rows[0].second),
            (1, 0),
            "WT_1 is the reference for KO_1"
        );

        let out = h.step(&mut app, vec![]);
        let opens = painted(&out, "Open");
        assert_eq!(opens.len(), 3);
        h.click(&mut app, opens[1].center());
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.chain.results().comparisons.is_some() && settled(x)
        });
        assert_eq!(
            app.chain.object(Role::Wt).unwrap().path,
            dir.join("KO_1").join("animal.stl")
        );
        assert_eq!(
            app.chain.object(Role::Ko).unwrap().path,
            dir.join("WT_2").join("animal.stl")
        );
        assert_eq!(app.names, SurfaceNames::new("KO_1", "WT_2"));
        h.step(&mut app, vec![]);
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.folder_voxel.is_none() && compared_and_settled(x) && !x.chain.recompare_pending()
        });
        let run = app.folder_run.as_ref().unwrap();
        let folder_voxel = run.voxel.unwrap();
        let ko_default = app.chain.wt_default_voxel().unwrap();
        assert!(
            ko_default > folder_voxel * 1.02,
            "{ko_default} against {folder_voxel}"
        );
        assert_eq!(
            app.chain.voxel(),
            AutoOr::Set(folder_voxel),
            "the folder's voxel"
        );
        let row = run.rows()[1].outcome.unwrap().as_ref().unwrap().dice;
        let results = app.chain.results();
        let opened = results.comparisons.as_ref().unwrap();
        let opened = opened.fit(FitKind::Rigid).unwrap().dice;
        assert!(
            (opened - row).abs() < 1e-3,
            "Dice {opened} against the row's {row}"
        );
    }

    #[test]
    fn dropping_files_on_the_window_opens_them_and_names_each_slot() {
        let dir = TempDir::new("drop-open");
        let a = write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0);
        let b = write_sphere(&dir, "b.stl", Vec3::new(1.0, 0.0, 0.0), 22.0);
        let c = write_sphere(&dir, "c.stl", Vec3::ZERO, 21.0);
        let mut app = stepped_app();
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.drop_files(&mut app, &[&b, &a]);
        let opening = |name: &str| painted_ends(&out, "Opening phenomesh-", name);
        assert_eq!(opening("/a.stl").len(), 1);
        assert_eq!(opening("/b.stl").len(), 1);
        assert!(
            opening("/a.stl")[0].top() < opening("/b.stl")[0].top(),
            "a.stl under WT, b.stl under KO"
        );
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.chain.results().comparisons.is_some() && settled(x)
        });
        assert_eq!(app.chain.object(Role::Wt).unwrap().path, a);
        assert_eq!(app.chain.object(Role::Ko).unwrap().path, b);
        let out = h.step(&mut app, vec![]);
        assert!(painted_texts(&out)
            .iter()
            .all(|(t, _)| !t.starts_with("Opening")));

        h.drop_files(&mut app, &[&c]);
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.chain.object(Role::Ko).is_some_and(|k| k.path == c) && settled(x)
        });
        assert_eq!(app.chain.object(Role::Wt).unwrap().path, a, "WT stays");

        let notes = dir.join("notes.txt");
        std::fs::write(&notes, "not a mesh").unwrap();
        h.drop_files(&mut app, &[&notes]);
        let out = h.step(&mut app, vec![]);
        let note = "Warning: nothing was opened. Phenomesh opens .stl and .obj files.";
        assert_eq!(painted(&out, note).len(), 1);
        assert_eq!(
            app.chain.object(Role::Ko).unwrap().path,
            c,
            "nothing changed"
        );
    }

    #[test]
    fn a_dropped_pleiad_obj_reads_its_scene_as_the_file_dialog_does() {
        let dir = TempDir::new("drop-scene");
        let obj = write_pleiad_obj(
            &dir,
            "animal.obj",
            &[("cortex", sphere_mesh(Vec3::ZERO, 20.0))],
        );
        write_scene(&dir, "allen_mouse_25um");
        let scene = dir.join("scene.json");
        let summary = |app: &CompareApp| {
            let wt = app.chain.object(Role::Wt).expect("WT loaded");
            assert_eq!(wt.path, obj);
            wt.scene.as_ref().map(|s| s.summary())
        };

        let mut by_dialog = stepped_app();
        let mut h = Harness::new();
        h.step(&mut by_dialog, vec![]);
        by_dialog.dialogs = FileDialogs::Answer(Some(obj.clone()));
        h.press(&mut by_dialog, CTRL, egui::Key::O);
        pump_until(&mut by_dialog, Duration::from_secs(30), |x| {
            x.chain.object(Role::Wt).is_some() && settled(x)
        });

        for dropped in [vec![obj.as_path()], vec![obj.as_path(), scene.as_path()]] {
            let mut by_drop = stepped_app();
            let mut h = Harness::new();
            h.step(&mut by_drop, vec![]);
            h.drop_files(&mut by_drop, &dropped);
            pump_until(&mut by_drop, Duration::from_secs(30), |x| {
                x.chain.object(Role::Wt).is_some() && settled(x)
            });
            assert!(
                by_drop.chain.object(Role::Ko).is_none(),
                "{dropped:?}: scene.json takes no slot"
            );
            assert!(summary(&by_drop).is_some(), "{dropped:?}");
            assert_eq!(summary(&by_drop), summary(&by_dialog), "{dropped:?}");
        }
    }

    #[test]
    fn two_dropped_files_say_which_one_is_the_reference_until_swapped() {
        let dir = TempDir::new("drop-reference");
        let ko = write_sphere(&dir, "ko.stl", Vec3::ZERO, 20.0);
        let wt = write_sphere(&dir, "wt.stl", Vec3::X, 22.0);
        let mut app = stepped_app();
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        h.drop_files(&mut app, &[&wt, &ko]);
        pump_until(&mut app, Duration::from_secs(60), compared_and_settled);
        let note = |out: &egui::FullOutput| {
            painted_texts(out)
                .into_iter()
                .any(|(t, _)| t.contains("is Surface 1, the reference: of two dropped files"))
        };
        let out = h.step(&mut app, vec![]);
        assert!(note(&out), "Files names the reference the names chose");
        assert!(painted_texts(&out)
            .iter()
            .any(|(t, _)| t.starts_with(&format!("{} is Surface 1", recent::with_folder(&ko)))));
        assert_eq!(app.swap(), Ok(()));
        pump_until(&mut app, Duration::from_secs(60), compared_and_settled);
        let out = h.step(&mut app, vec![]);
        assert!(!note(&out), "a swap is a choice: the note goes");
    }

    #[test]
    fn a_dropped_pair_swapped_and_swapped_back_is_as_it_was_dropped() {
        let dir = TempDir::new("drop-swap-notes");
        let ko = write_sphere(&dir, "ko.stl", Vec3::ZERO, 20.0);
        let wt = write_sphere(&dir, "wt.stl", Vec3::X, 22.0);
        let mut app = stepped_app();
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        h.drop_files(&mut app, &[&wt, &ko]);
        pump_until(&mut app, Duration::from_secs(60), compared_and_settled);
        app.names = SurfaceNames::new("Control", "Mutant");
        let drop_note = |out: &egui::FullOutput| {
            painted_texts(out)
                .iter()
                .any(|(t, _)| t.contains("the reference: of two dropped files"))
        };
        let out = h.step(&mut app, vec![]);
        assert_eq!(
            (drop_note(&out), names_offer(&out)),
            (true, false),
            "dropped"
        );
        let out = swap_and_settle(&mut h, &mut app);
        assert_eq!(
            (drop_note(&out), names_offer(&out)),
            (false, true),
            "swapped once"
        );
        let out = swap_and_settle(&mut h, &mut app);
        assert_eq!(
            (drop_note(&out), names_offer(&out)),
            (true, false),
            "swapped back: the dropped pair is open again, each file under its name"
        );
    }

    #[test]
    fn swap_the_names_too_moves_the_names_and_takes_the_offer_away() {
        let (mut app, _dir) = compared_spheres("swap-names-too");
        app.names = SurfaceNames::new("Control", "Mutant");
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = swap_and_settle(&mut h, &mut app);
        assert!(names_offer(&out), "swapped: the names can follow");
        h.click(&mut app, leftmost(&out, "Swap the names too").center());
        let out = h.step(&mut app, vec![]);
        assert!(!names_offer(&out), "the names followed");
        assert_eq!(app.names, SurfaceNames::new("Mutant", "Control"));
    }

    fn names_offer(out: &egui::FullOutput) -> bool {
        let texts = painted_texts(out);
        let has = |part: &str| texts.iter().any(|(t, _)| t.contains(part));
        has("The names stayed in place.") && has("Swap the names too")
    }

    fn swap_and_settle(h: &mut Harness, app: &mut CompareApp) -> egui::FullOutput {
        let out = h.step(app, vec![]);
        h.click(app, leftmost(&out, "Swap 1 and 2").center());
        pump_until(app, Duration::from_secs(60), compared_and_settled);
        h.step(app, vec![])
    }

    #[test]
    fn swapping_back_takes_the_offer_to_swap_the_names_away() {
        let (mut app, _dir) = compared_spheres("swap-back");
        app.names = SurfaceNames::new("Control", "Mutant");
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let before = app.open_paths();
        let out = swap_and_settle(&mut h, &mut app);
        assert!(names_offer(&out), "swapped: the names can follow");
        let out = swap_and_settle(&mut h, &mut app);
        assert_eq!(app.open_paths(), before, "each file is back under its name");
        assert!(
            !names_offer(&out),
            "so there is nothing for the names to follow"
        );
    }

    #[test]
    fn names_set_by_hand_after_a_swap_can_follow_the_next_one() {
        let (mut app, _dir) = compared_spheres("swap-rename-swap");
        app.names = SurfaceNames::new("Control", "Mutant");
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = swap_and_settle(&mut h, &mut app);
        assert!(names_offer(&out), "swapped: the names can follow");
        app.names = SurfaceNames::new("Mutant", "Control");
        let out = swap_and_settle(&mut h, &mut app);
        assert!(
            names_offer(&out),
            "swapped again: the names can follow again"
        );
    }

    #[test]
    fn files_held_over_the_window_show_where_they_would_go() {
        let (mut app, dir) = compared_spheres("drop-hint");
        let mut h = Harness::new();
        let out = h.step(&mut app, vec![]);
        assert!(painted(&out, "Drop to open").is_empty());

        let new_ko = dir.join("cortex_KO.stl");
        let scene = dir.join("scene.json");
        let out = h.hover_files(&mut app, &[Some(&new_ko), Some(&scene)]);
        let rule = drop_rule(&app.names);
        for text in [
            "Drop to open",
            "Surface 2: cortex_KO.stl, replacing b.stl",
            DROP_LEFT_OUT,
            &rule,
        ] {
            assert_eq!(painted(&out, text).len(), 1, "{text}");
        }
        assert!(painted_texts(&out)
            .iter()
            .all(|(t, _)| !t.starts_with("Surface 1: ")));

        let pair = [dir.join("x.stl"), dir.join("y.stl")];
        let out = h.hover_files(&mut app, &[Some(&pair[0]), Some(&pair[1])]);
        assert_eq!(
            painted(&out, "Surface 1 (the reference): x.stl, replacing a.stl").len(),
            1,
            "the reference is named before it is chosen"
        );

        let out = h.hover_files(&mut app, &[None, None]);
        assert_eq!(painted(&out, "Drop to open").len(), 1, "unnamed files");
        assert_eq!(painted(&out, &rule).len(), 1);

        let many = [dir.join("1.stl"), dir.join("2.stl"), dir.join("3.stl")];
        let many: Vec<Option<&Path>> = many.iter().map(|p| Some(p.as_path())).collect();
        let out = h.hover_files(&mut app, &many);
        let warning = "Warning: 3 meshes is more than two.";
        assert_eq!(painted(&out, warning).len(), 1);

        let out = h.step(&mut app, vec![]);
        assert!(
            painted(&out, "Drop to open").is_empty(),
            "gone once they leave"
        );
    }

    #[test]
    fn the_empty_view_says_which_files_are_opening_and_which_is_missing() {
        let dir = TempDir::new("opening-view");
        let wt = write_sphere(&dir, "a_wt.stl", Vec3::ZERO, 20.0);
        let ko = write_sphere(&dir, "b_ko.stl", Vec3::X, 22.0);
        let first_steps = "Open two surfaces";
        let mut app = stepped_app();
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.drop_files(&mut app, &[&wt, &ko]);
        let controls = egui::containers::panel::PanelState::load(&h.ctx, "left_panel".into())
            .unwrap()
            .rect;
        let [wt_line, ko_line] = ["/a_wt.stl…", "/b_ko.stl…"].map(|name| {
            let found = painted_ends(&out, "Opening phenomesh-", name);
            assert_eq!(found.len(), 1, "{name}");
            assert!(found[0].left() > controls.right(), "{name}: in the view");
            found[0]
        });
        assert!(wt_line.top() < ko_line.top(), "surface 1 first");
        assert!(painted(&out, first_steps).is_empty(), "no first steps");

        let mut app = stepped_app();
        app.open(Role::Ko, ko.clone());
        pump_until(&mut app, Duration::from_secs(30), |x| {
            x.chain.object(Role::Ko).is_some() && settled(x)
        });
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        assert_eq!(
            painted(&out, "Open Surface 1").len(),
            1,
            "surface 2 alone asks for surface 1"
        );
        let texts = painted_texts(&out);
        assert!(
            texts.iter().any(|(t, r)| t
                .starts_with(&format!("Surface 2 is {};", recent::with_folder(&ko)))
                && r.left() > controls.right()),
            "and names surface 2's file"
        );
        assert!(painted(&out, first_steps).is_empty(), "no first steps");
        assert!(texts.iter().all(|(t, _)| !t.starts_with("Opening")));
    }

    #[test]
    fn the_empty_view_names_the_formats_how_to_open_them_and_what_follows() {
        let formats = "Formats  STL or OBJ surface meshes, from any segmentation software. An OBJ \
                       from Pleiad keeps its atlas directions when its scene.json is in the \
                       same folder.";
        let then = "Then  Surface 2 is aligned onto Surface 1, rigid by default so a size \
                    difference stays visible. The numbers and the other views follow. Click a \
                    surface's name on the left to rename it.";
        let open = "To open  Open… under Surface 1 and under Surface 2 on the left, or Ctrl+O for \
                    Surface 1 and Ctrl+Shift+O for Surface 2";
        let mut app = stepped_app();
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        let with_drop = format!("{open}, or drag the files onto this window.");
        for text in ["Open two surfaces", formats, &with_drop, then] {
            assert_eq!(painted(&out, text).len(), 1, "{text}");
        }

        app.drop_supported = false;
        let out = h.step(&mut app, vec![]);
        assert_eq!(
            painted(&out, &format!("{open}.")).len(),
            1,
            "no dropping on Wayland"
        );
        assert!(painted(&out, &with_drop).is_empty());

        let dir = TempDir::new("first-steps");
        app.open(Role::Wt, write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0));
        pump_until(&mut app, Duration::from_secs(30), |x| {
            x.chain.object(Role::Wt).is_some() && settled(x)
        });
        let out = h.step(&mut app, vec![]);
        assert!(painted(&out, formats).is_empty(), "gone once WT is open");
    }

    #[test]
    fn jargon_is_explained_on_hover() {
        let (mut app, _dir) = compared_spheres("jargon-hover");
        let fits = *app.chain.results().fits.unwrap();
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        let names = app.names.clone();
        let mut cases = vec![
            (leftmost(&out, "Closed"), CLOSED_NOTE.to_string()),
            (
                leftmost(&out, "Rigid"),
                names.fill(fit_note(FitKind::Rigid)),
            ),
            (
                leftmost(&out, "Scaled"),
                names.fill(fit_note(FitKind::Scaled)),
            ),
            (
                leftmost(&out, "As exported"),
                names.fill(fit_note(FitKind::AsExported)),
            ),
        ];
        let length = Measure::new(Unit::Length, "µm");
        let ratio = Measure::new(Unit::Ratio, "µm");
        for (name, measure) in [
            ("assd", length),
            ("rms_surface_distance", length),
            ("hausdorff", length),
            ("hausdorff_95", length),
            ("mean_signed_distance_s1_to_s2", length),
            ("volume_ratio_s2_s1", ratio),
            ("dice", ratio),
            ("jaccard", ratio),
        ] {
            let (label, note) = comparison_label(name).unwrap();
            let shown = row_name(&names.fill(label), measure);
            cases.push((leftmost(&out, &shown), names.fill(note)));
        }
        for (rect, note) in cases {
            let shown = h.hover(&mut app, rect.center());
            assert_eq!(painted(&shown, &note).len(), 1, "{note}");
        }

        h.open_group(&mut app, "Fit details");
        let out = h.step(&mut app, vec![]);
        let start = candidate_label(fits[FitKind::Rigid].candidate);
        let start_note = names.fill(START_NOTE);
        for (rect, note) in [
            (leftmost(&out, ICP_RMS_LABEL), ICP_RMS_NOTE),
            (leftmost(&out, "Start"), &start_note),
            (leftmost(&out, &start), &start_note),
        ] {
            let shown = h.hover(&mut app, rect.center());
            assert_eq!(painted(&shown, note).len(), 1, "{note}");
        }
    }

    #[test]
    fn the_selected_view_stands_out_from_its_track_without_relying_on_hue() {
        fn walk(shape: &egui::Shape, found: &mut Vec<egui::epaint::RectShape>) {
            match shape {
                egui::Shape::Rect(r) => found.push(r.clone()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, found)),
                _ => {}
            }
        }
        let (mut app, _dir) = compared_spheres("selected-segment");
        let mut h = Harness::new();
        let out = h.step(&mut app, vec![]);
        let mut rects = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, &mut rects);
        }
        for label in [app.look.view.label(), app.chain.active().label()] {
            let text = painted(&out, label)[0];
            let mut around: Vec<_> = rects
                .iter()
                .filter(|r| r.rect.contains_rect(text))
                .collect();
            around.sort_by(|a, b| a.rect.area().total_cmp(&b.rect.area()));
            let (button, track) = (around[0], around[1]);
            let ratio = theme::contrast(button.stroke.color, track.fill);
            assert!(
                ratio >= 3.0,
                "{label}'s outline is {ratio:.2}:1 on its track"
            );
        }
    }

    #[test]
    fn keyboard_focus_on_the_dialogs_indigo_button_shows() {
        fn walk(shape: &egui::Shape, found: &mut Vec<egui::epaint::RectShape>) {
            match shape {
                egui::Shape::Rect(r) => found.push(r.clone()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, found)),
                _ => {}
            }
        }
        let (mut app, _dir) = compared_spheres("focus-primary");
        app.example_question = true;
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        h.press(&mut app, egui::Modifiers::NONE, egui::Key::Tab);
        let mut out = h.step(&mut app, vec![]);
        for _ in 0..60 {
            h.time += 0.05;
            out = h.step(&mut app, vec![]);
        }
        let label = painted(&out, "Open the example")[0];
        let mut rects = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, &mut rects);
        }
        let mut around: Vec<_> = rects
            .iter()
            .filter(|r| r.rect.contains_rect(label))
            .collect();
        around.sort_by(|a, b| a.rect.area().total_cmp(&b.rect.area()));
        let button = around
            .iter()
            .find(|r| r.fill == theme::ACCENT)
            .expect("the button is indigo")
            .rect;
        let best = around
            .iter()
            .filter(|r| r.stroke.width >= 2.0)
            .map(|r| {
                let behind = if button.contains_rect(r.rect) {
                    theme::ACCENT
                } else {
                    theme::SURFACE
                };
                theme::contrast(r.stroke.color, behind)
            })
            .fold(0.0, f64::max);
        assert!(best >= 3.0, "focus shows at {best:.2}:1");
    }

    #[test]
    fn a_warning_painted_on_the_3d_view_reads_against_it() {
        let (mut app, _dir) = compared_spheres("status-on-view");
        fail_the_comparison(&mut app);
        let mut h = Harness::new();
        let out = h.step(&mut app, vec![]);
        let on_view: Vec<_> = status_coloured_texts(&out)
            .into_iter()
            .filter(|(text, _)| text.starts_with("Error: the last compare failed"))
            .collect();
        assert_eq!(on_view.len(), 1, "{on_view:?}");
        for (text, colour) in on_view {
            let ratio = theme::contrast(colour, theme::VIEW_PANEL);
            assert!(ratio >= 4.5, "{text:?} is {ratio:.2}:1 on the view");
        }
    }

    #[test]
    fn warnings_and_errors_say_so_in_words_not_only_in_colour() {
        let (mut app, dir) = compared_spheres("status-words");
        assert_eq!(app.save_setup_as("A"), SaveOutcome::Saved);
        app.setups.request_delete("A");

        let active = app.chain.active();
        let far = Nudge {
            shift: [1e7, 0.0, 0.0],
            ..Nudge::default()
        };
        app.set_nudge(active, far);
        settle_recompute(&mut app);
        let fit_note = app
            .chain
            .results()
            .fit_note
            .expect("the fit gave way")
            .to_string();
        let unavailable = app.chain.fit_unavailable(active).unwrap().to_string();
        fail_the_comparison(&mut app);
        let grid = app.chain.results().compare_error.unwrap().to_string();
        let junk = dir.join("junk.stl");
        std::fs::write(&junk, b"not a mesh").unwrap();
        app.open(Role::Ko, junk);
        pump_until(&mut app, Duration::from_secs(60), |a| {
            settled(a) && a.chain.results().file_errors[Role::Ko].is_some()
        });
        let file_error = app.chain.results().file_errors[Role::Ko].clone().unwrap();
        app.set_voxel(1e-6);
        let voxel_error = app
            .chain
            .results()
            .voxel_error
            .expect("refused")
            .to_string();

        app.look.palette.ko = app.look.palette.wt;
        app.exports.status = Some(Outcome::Failed("Could not render the 3D view.".into()));
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        h.open_group(&mut app, "Setups");
        let out = h.step(&mut app, vec![]);
        let expected = [
            format!("Error: {file_error}"),
            format!("Warning: {fit_note}"),
            format!("Error: {unavailable}"),
            "Warning: The two surface colours are hard to tell apart.".to_string(),
            format!("Error: voxel size not applied. {voxel_error}"),
            "Error: Could not render the 3D view.".to_string(),
            format!("Error: {grid}"),
            "Warning: Delete 'A'?".to_string(),
            "Error: the last compare failed, so this view is out of date. Details under Numbers."
                .to_string(),
        ];
        for text in &expected {
            assert_eq!(painted(&out, text).len(), 1, "{text}");
        }
        let coloured = status_coloured_texts(&out);
        assert_eq!(coloured.len(), expected.len(), "{coloured:?}");
        for (text, colour) in coloured {
            let word = if colour == ERROR_COLOR || colour == theme::VIEW_ERROR {
                "Error: "
            } else {
                "Warning: "
            };
            assert!(
                text.starts_with(word),
                "{text:?} relies on its colour alone"
            );
        }

        app.show_numbers = false;
        for _ in 0..30 {
            h.step(&mut app, vec![]);
        }
        let out = h.step(&mut app, vec![]);
        let in_view =
            format!("Error: the last compare failed, so this view is out of date. {grid}");
        assert_eq!(
            painted(&out, &in_view).len(),
            1,
            "with Numbers hidden, the view carries the message and its next step"
        );
    }

    fn flicker_note(app: &mut CompareApp, i: usize) {
        app.drop_note = (i % 2 == 1).then(|| "nothing was opened. Not a mesh.".to_string());
    }

    #[test]
    fn the_setup_name_keeps_its_keystrokes_while_the_panel_above_changes() {
        let dir = TempDir::new("type-setup-name");
        let sphere = write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0);
        let mut app = stepped_app();
        let other = write_sphere(&dir, "b.stl", Vec3::ZERO, 18.0);
        open_alone(&mut app, Role::Ko, other);
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        assert!(
            painted(&out, "New setup name").is_empty(),
            "Setups starts closed"
        );
        h.open_group(&mut app, "Setups");
        let out = h.step(&mut app, vec![]);
        let hint = painted(&out, "New setup name");
        assert_eq!(hint.len(), 1, "the empty name field shows its hint");
        h.click(&mut app, hint[0].center());
        h.type_text(&mut app, "Striatum", flicker_note);
        assert_eq!(
            app.setups.new_name(),
            "Striatum",
            "a line coming and going above"
        );
        app.drop_note = None;
        app.open(Role::Wt, sphere);
        let start = Instant::now();
        while !(app.chain.object(Role::Wt).is_some() && settled(&app)) {
            assert!(start.elapsed() < Duration::from_secs(30), "WT never loaded");
            h.step(&mut app, vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
        h.type_text(&mut app, " figure", |_, _| {});
        assert_eq!(
            app.setups.new_name(),
            "Striatum figure",
            "typing on after the load"
        );
    }

    #[test]
    fn a_nudge_box_keeps_its_keystrokes_while_the_panel_above_changes() {
        let (mut app, _dir) = compared_spheres("type-nudge");
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        let rotate = painted(&out, "Rotate");
        assert_eq!(rotate.len(), 1, "{rotate:?}");
        h.click_right_of(&mut app, rotate[0]);
        h.type_text(&mut app, "12.5", flicker_note);
        assert_eq!(
            app.chain.nudge(app.chain.active()).rot_deg,
            [12.5, 0.0, 0.0],
            "a line coming and going above"
        );
    }

    fn obj_with_scene(root: &Path, sub: &str, atlas: &str) -> PathBuf {
        let dir = root.join(sub);
        std::fs::create_dir_all(&dir).unwrap();
        write_scene(&dir, atlas);
        write_pleiad_obj(
            &dir,
            "animal.obj",
            &[("fiber_tracts", sphere_mesh(Vec3::ZERO, 20.0))],
        )
    }

    const PERENS: &str = "perens_lsfm_mouse_20um:1.2";
    const ANATOMICAL: [&str; 6] = ["L", "R", "V", "D", "P", "A"];

    #[test]
    fn the_gizmo_is_drawn_in_the_view_s_bottom_right_corner() {
        let root = TempDir::new("gizmo-screen");
        let mut app = stepped_app();
        app.look.export_size = ExportSize::MatchView;
        app.open(Role::Wt, obj_with_scene(&root, "wt", PERENS));
        pump_until(&mut app, Duration::from_secs(30), |a| {
            a.chain.object(Role::Wt).is_some() && settled(a)
        });
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        let button_text_inset = VIEW_BUTTONS_INSET + h.ctx.global_style().spacing.button_padding.x;
        let right = painted(&out, "Help")[0].right() + button_text_inset;
        let bottom = HARNESS_WINDOW.y;
        let (lo, hi) = (
            orientation::GIZMO_MARGIN_PT,
            orientation::GIZMO_MARGIN_PT + orientation::GIZMO_SIZE_PT,
        );
        for name in ANATOMICAL {
            let rects = painted(&out, name);
            assert_eq!(rects.len(), 9, "{name}: the fill and eight outline copies");
            for r in rects {
                let c = r.center();
                assert!(
                    (right - hi - 2.0..=right - lo + 2.0).contains(&c.x)
                        && (bottom - hi - 2.0..=bottom - lo + 2.0).contains(&c.y),
                    "{name} at {c:?}, the view's corner is ({right}, {bottom})"
                );
            }
        }
        assert!(painted(&out, "X").is_empty(), "WT's scene names the axes");

        let centre = egui::pos2(right - lo - 35.0, bottom - lo - 35.0);
        h.step(&mut app, vec![egui::Event::PointerMoved(centre)]);
        let shown = (0..120).any(|_| {
            let out = h.step(&mut app, vec![]);
            !painted(&out, orientation::PERENS_LEGEND).is_empty()
        });
        assert!(shown, "the legend shows on hover");

        let out = h.step(&mut app, vec![]);
        h.click(&mut app, painted(&out, "Show orientation")[0].center());
        assert!(!app.look.show_gizmo);
        let out = h.step(&mut app, vec![]);
        for name in ANATOMICAL {
            assert!(painted(&out, name).is_empty(), "{name} still painted");
        }
        assert!(app.look.export_gizmo);
        h.click(
            &mut app,
            painted(&out, "Include orientation in exports")[0].center(),
        );
        assert!(!app.look.export_gizmo);
    }

    #[test]
    fn wt_names_the_gizmo_and_exports_take_it_only_when_included() {
        let root = TempDir::new("gizmo-names");
        let perens = obj_with_scene(&root, "perens", PERENS);
        let allen = obj_with_scene(&root, "allen", "allen_mouse_25um:3");
        let mut app = stepped_app();
        app.open(Role::Wt, perens.clone());
        app.open(Role::Ko, allen.clone());
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.chain.results().comparisons.is_some() && settled(x)
        });
        app.camera.orbit(40.0, -15.0);
        let gizmo = app.orientation();
        assert_eq!(gizmo.labels.legend, Some(orientation::PERENS_LEGEND));
        assert_eq!(
            gizmo.axes,
            orientation::orientation_axes(app.camera.view()),
            "the camera as it is"
        );
        assert_eq!(app.export_gizmo(), Some(gizmo), "included by default");
        app.look.export_gizmo = false;
        assert_eq!(app.export_gizmo(), None);
        match render::headless_render_state() {
            Some(rs) => {
                app.view_px = [64, 48];
                assert_eq!(
                    app.screenshot_request(&rs).unwrap().annotations.orientation,
                    None
                );
                assert_eq!(
                    app.figure_request(&rs)
                        .unwrap()
                        .scene_annotations
                        .orientation,
                    None
                );
                app.look.export_gizmo = true;
                let shot = app.screenshot_request(&rs).unwrap();
                assert_eq!(shot.annotations.orientation, Some(gizmo));
                assert_eq!(
                    app.figure_request(&rs)
                        .unwrap()
                        .scene_annotations
                        .orientation,
                    Some(gizmo)
                );
            }
            None => eprintln!("renderer part skipped: no GPU"),
        }
        app.open(Role::Wt, allen.clone());
        app.open(Role::Ko, perens.clone());
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.chain.object(Role::Wt).is_some_and(|w| w.path == allen)
                && x.chain.object(Role::Ko).is_some_and(|k| k.path == perens)
                && settled(x)
        });
        assert_eq!(app.orientation().labels, orientation::axis_labels(None));
    }

    #[test]
    fn the_rename_box_keeps_its_keystrokes_while_the_panel_above_changes() {
        let dir = TempDir::new("rename-box");
        let mut app = stepped_app();
        open_alone(
            &mut app,
            Role::Ko,
            write_sphere(&dir, "b.stl", Vec3::ZERO, 18.0),
        );
        app.setups.put(setups::Setup {
            name: "Cortex".into(),
            ..setups::Setup::default()
        });
        app.setups.select(Some("Cortex".into()));
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        h.open_group(&mut app, "Setups");
        let out = h.step(&mut app, vec![]);
        h.click(&mut app, painted(&out, "Rename…")[0].center());
        assert_eq!(
            app.setups.rename_draft(),
            Some("Cortex"),
            "the rename box opened"
        );
        let out = h.step(&mut app, vec![]);
        let names = painted(&out, "Cortex");
        assert_eq!(names.len(), 2, "{names:?}");
        h.click_right_of(&mut app, names[1]);
        h.type_text(&mut app, " 2", flicker_note);
        assert_eq!(app.setups.rename_draft(), Some("Cortex 2"));
        app.drop_note = None;
        let out = h.step(&mut app, vec![]);
        h.click(&mut app, painted(&out, "OK")[0].center());
        assert_eq!(app.setups.list()[0].name, "Cortex 2", "OK renames it");
        assert_eq!(app.setups.rename_draft(), None);
    }

    fn caption_at_view_edge(app: &mut CompareApp) {
        app.look.export_size = ExportSize::MatchView;
    }

    #[test]
    fn both_panels_can_be_dragged_within_their_bounds() {
        let (mut app, _dir) = compared_spheres("panel-drag");
        caption_at_view_edge(&mut app);
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let toolbar_inset = VIEW_BUTTONS_INSET + h.ctx.global_style().spacing.button_padding.x;
        let view_edges = |h: &mut Harness, app: &mut CompareApp| {
            let out = h.step(app, vec![]);
            let left = painted(&out, &app.caption().unwrap())[0].left() - CAPTION_INSET.x;
            let right = painted(&out, "Help")[0].right() + toolbar_inset;
            (left.round(), right.round())
        };
        let window = HARNESS_WINDOW.x;
        let y = 600.0;
        let (left, right) = view_edges(&mut h, &mut app);
        assert_eq!(
            (left, right),
            (CONTROLS_WIDTH.default, window - NUMBERS_WIDTH.default),
            "the default widths"
        );

        h.drag(
            &mut app,
            egui::pos2(left - 2.0, y),
            egui::pos2(left + 50.0, y),
        );
        assert_eq!(
            view_edges(&mut h, &mut app).0,
            CONTROLS_WIDTH.default + 50.0,
            "the controls follow the drag"
        );
        let edge = CONTROLS_WIDTH.default + 50.0;
        h.drag(&mut app, egui::pos2(edge - 2.0, y), egui::pos2(window, y));
        assert_eq!(
            view_edges(&mut h, &mut app).0,
            0.4 * window - 270.0,
            "no wider than 40 % of the window less Numbers"
        );
        h.drag(&mut app, egui::pos2(368.0, y), egui::pos2(0.0, y));
        let min = CONTROLS_WIDTH.min;
        assert_eq!(
            view_edges(&mut h, &mut app).0,
            min,
            "no narrower than the minimum"
        );

        h.drag(
            &mut app,
            egui::pos2(right + 2.0, y),
            egui::pos2(right - 60.0, y),
        );
        let right = view_edges(&mut h, &mut app).1;
        assert_eq!(
            right,
            window - (NUMBERS_WIDTH.default + 60.0),
            "Numbers follows the drag"
        );
        h.drag(&mut app, egui::pos2(right + 2.0, y), egui::pos2(0.0, y));
        let right = view_edges(&mut h, &mut app).1;
        assert_eq!(
            right,
            window - (0.4 * window - min),
            "no wider than 40 % of the window less the controls"
        );
        h.drag(&mut app, egui::pos2(right + 2.0, y), egui::pos2(window, y));
        let right = view_edges(&mut h, &mut app).1;
        assert_eq!(right, window - 220.0, "no narrower than the minimum");

        app.show_numbers = false;
        h.drag(&mut app, egui::pos2(min - 2.0, y), egui::pos2(window, y));
        let out = h.step(&mut app, vec![]);
        let left = painted(&out, &app.caption().unwrap())[0].left() - CAPTION_INSET.x;
        assert_eq!(
            left.round(),
            480.0,
            "with Numbers hidden, no wider than the controls' own maximum"
        );
    }

    #[test]
    fn the_panels_leave_the_view_60_percent_of_the_window_where_their_minimums_allow() {
        let (min_both, cap) = (CONTROLS_WIDTH.min + NUMBERS_WIDTH.min, MAX_PANELS_SHARE);
        assert_eq!(
            cap, 0.4,
            "the panels' share that leaves the view 60 percent"
        );
        for width in [1024.0, 1200.0, 1440.0, 1600.0, 2560.0] {
            for show_numbers in [true, false] {
                let mut app = CompareApp {
                    show_numbers,
                    ..stepped_app()
                };
                let dir = TempDir::new("panel-share");
                open_alone(
                    &mut app,
                    Role::Wt,
                    write_sphere(&dir, "a.stl", Vec3::ZERO, 18.0),
                );
                let mut h = Harness::sized(egui::vec2(width, 900.0));
                h.step(&mut app, vec![]);
                let rect = |h: &Harness, id: &str| {
                    egui::containers::panel::PanelState::load(&h.ctx, egui::Id::new(id))
                        .unwrap()
                        .rect
                };
                let view = |h: &Harness| {
                    let right = if show_numbers {
                        rect(h, "numbers_panel").left()
                    } else {
                        width
                    };
                    (rect(h, "left_panel").right(), right)
                };
                let y = 450.0;
                let widen_controls = |h: &mut Harness, app: &mut CompareApp| {
                    let edge = view(h).0;
                    h.drag(app, egui::pos2(edge - 2.0, y), egui::pos2(width, y));
                };
                widen_controls(&mut h, &mut app);
                if show_numbers {
                    let edge = view(&h).1;
                    h.drag(&mut app, egui::pos2(edge + 2.0, y), egui::pos2(0.0, y));
                    widen_controls(&mut h, &mut app);
                }
                let (left, right) = view(&h);
                let panels = left + width - right;
                let case = format!("{width} pt wide, Numbers shown: {show_numbers}");
                let minimums = if show_numbers {
                    min_both
                } else {
                    CONTROLS_WIDTH.min
                };
                if minimums <= cap * width {
                    assert!(
                        panels <= cap * width,
                        "{case}: the view spans {left}..{right}"
                    );
                    let most = if show_numbers {
                        CONTROLS_WIDTH.max + NUMBERS_WIDTH.max
                    } else {
                        CONTROLS_WIDTH.max
                    };
                    assert_eq!(
                        panels,
                        (cap * width).floor().min(most),
                        "{case}: the panels reach their share"
                    );
                } else {
                    assert_eq!(panels, minimums, "{case}: both panels at their minimum");
                }
            }
        }
    }

    const PANELS_SHOWN: [[bool; 3]; 8] = [
        [true, true, true],
        [true, true, false],
        [true, false, true],
        [true, false, false],
        [false, true, true],
        [false, true, false],
        [false, false, true],
        [false, false, false],
    ];

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Kept {
        Carried,
        Least,
        Most,
    }

    fn panel_layout(h: &Harness, app: &CompareApp) -> [f32; 4] {
        let width = |id: &str| {
            egui::containers::panel::PanelState::load(&h.ctx, egui::Id::new(id))
                .map_or(0.0, |p| p.rect.width())
        };
        [
            width("left_panel"),
            width("numbers_panel"),
            width("manual_panel"),
            app.view_size[0],
        ]
    }

    fn drag_panel_edge(h: &mut Harness, app: &mut CompareApp, id: &str, to: f32) {
        let rect = egui::containers::panel::PanelState::load(&h.ctx, egui::Id::new(id))
            .expect("the panel is laid out")
            .rect;
        let from = if id == "left_panel" {
            rect.right() - 2.0
        } else {
            rect.left() + 2.0
        };
        let y = 400.0;
        h.drag(app, egui::pos2(from, y), egui::pos2(to, y));
        h.settle(app);
    }

    fn show_panels(h: &mut Harness, app: &mut CompareApp, [controls, numbers, manual]: [bool; 3]) {
        app.show_controls = controls;
        app.show_numbers = numbers;
        app.show_manual = manual;
        h.settle(app);
    }

    fn assert_layouts<T: PartialEq + std::fmt::Debug>(found: &[T], want: &[T]) {
        if found != want {
            for row in found {
                println!("        {row:?},");
            }
            let first = found.iter().zip(want).position(|(f, w)| f != w);
            panic!(
                "{} rows found, {} wanted; the first that differs: {first:?}",
                found.len(),
                want.len()
            );
        }
    }

    #[test]
    fn the_panel_widths_follow_the_window_the_panels_shown_and_their_kept_widths() {
        let (mut app, _dir) = compared_spheres("panel-table");
        let mut h = Harness::sized(egui::vec2(2560.0, 800.0));
        h.settle(&mut app);
        let mut table = Vec::new();
        for window in [2560.0, 1600.0, 1280.0, 1100.5, 1024.0] {
            h.window = egui::vec2(window, 800.0);
            for kept in [Kept::Carried, Kept::Least, Kept::Most] {
                show_panels(&mut h, &mut app, [true, true, false]);
                let manual_to = match kept {
                    Kept::Carried => None,
                    Kept::Least => {
                        drag_panel_edge(&mut h, &mut app, "left_panel", 0.0);
                        drag_panel_edge(&mut h, &mut app, "numbers_panel", window);
                        Some(window)
                    }
                    Kept::Most => {
                        drag_panel_edge(&mut h, &mut app, "left_panel", window);
                        drag_panel_edge(&mut h, &mut app, "numbers_panel", 0.0);
                        drag_panel_edge(&mut h, &mut app, "left_panel", window);
                        Some(0.0)
                    }
                };
                if let Some(to) = manual_to {
                    show_panels(&mut h, &mut app, [true, true, true]);
                    drag_panel_edge(&mut h, &mut app, "manual_panel", to);
                }
                let layouts = PANELS_SHOWN.map(|shown| {
                    show_panels(&mut h, &mut app, shown);
                    panel_layout(&h, &app)
                });
                table.push((window, kept, layouts));
            }
        }
        assert_layouts(&table, &PANEL_TABLE);
    }

    fn record_until_settled(
        h: &mut Harness,
        app: &mut CompareApp,
        steps: Vec<Vec<egui::Event>>,
    ) -> Vec<[f32; 4]> {
        let mut trace = Vec::new();
        for events in steps {
            h.step(app, events);
            trace.push(panel_layout(h, app));
        }
        for _ in 0..MOST_FRAMES_TO_SETTLE {
            let out = h.step(app, vec![]);
            trace.push(panel_layout(h, app));
            if !asks_for_the_next_frame(&out) {
                return trace;
            }
        }
        panic!("the panels still move after {MOST_FRAMES_TO_SETTLE} frames");
    }

    #[test]
    fn the_panel_widths_follow_a_drag_and_a_panel_coming_or_going_frame_by_frame() {
        let (mut app, _dir) = compared_spheres("panel-trace");
        let mut h = Harness::sized(egui::vec2(1280.0, 800.0));
        h.settle(&mut app);
        show_panels(&mut h, &mut app, [true, false, false]);
        drag_panel_edge(&mut h, &mut app, "left_panel", 360.0);
        show_panels(&mut h, &mut app, [true, false, true]);
        drag_panel_edge(&mut h, &mut app, "manual_panel", 0.0);
        let edge = panel_layout(&h, &app)[0];
        let (y, from, to) = (400.0, edge - 2.0, edge + 98.0);
        let at = |x| egui::pos2(x, y);
        let button = |x, pressed| egui::Event::PointerButton {
            pos: at(x),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let controls_dragged_against_the_manual = record_until_settled(
            &mut h,
            &mut app,
            vec![
                vec![egui::Event::PointerMoved(at(from))],
                vec![button(from, true)],
                vec![egui::Event::PointerMoved(at(from + 10.0))],
                vec![egui::Event::PointerMoved(at(to))],
                vec![button(to, false)],
            ],
        );

        h.window = egui::vec2(1600.0, 800.0);
        show_panels(&mut h, &mut app, [false, true, false]);
        drag_panel_edge(&mut h, &mut app, "numbers_panel", 0.0);
        app.show_controls = true;
        let controls_back_beside_wide_numbers = record_until_settled(&mut h, &mut app, vec![]);
        app.show_controls = false;
        let controls_gone_beside_numbers = record_until_settled(&mut h, &mut app, vec![]);

        h.window = egui::vec2(1024.0, 800.0);
        show_panels(&mut h, &mut app, [true, true, false]);
        app.show_manual = true;
        let manual_opening_at_1024 = record_until_settled(&mut h, &mut app, vec![]);
        app.show_manual = false;
        let manual_closing_at_1024 = record_until_settled(&mut h, &mut app, vec![]);

        let traces = [
            controls_dragged_against_the_manual,
            controls_back_beside_wide_numbers,
            controls_gone_beside_numbers,
            manual_opening_at_1024,
            manual_closing_at_1024,
        ];
        assert_layouts(&traces, &PANEL_TRACES.map(<[_]>::to_vec));
    }

    const PANEL_TABLE: [(f32, Kept, [[f32; 4]; 8]); 15] = [
        (
            2560.0,
            Kept::Carried,
            [
                [320.0, 270.0, 380.03125, 1589.9688],
                [320.0, 270.0, 380.03125, 1970.0],
                [320.0, 270.0, 380.03125, 1859.9688],
                [320.0, 270.0, 380.03125, 2240.0],
                [320.0, 270.0, 380.03125, 1909.9688],
                [320.0, 270.0, 380.03125, 2290.0],
                [320.0, 270.0, 380.03125, 2179.9688],
                [320.0, 270.0, 380.03125, 2560.0],
            ],
        ),
        (
            2560.0,
            Kept::Least,
            [
                [308.0, 220.0, 300.0, 1732.0],
                [308.0, 220.0, 300.0, 2032.0],
                [308.0, 220.0, 300.0, 1952.0],
                [308.0, 220.0, 300.0, 2252.0],
                [308.0, 220.0, 300.0, 2040.0],
                [308.0, 220.0, 300.0, 2340.0],
                [308.0, 220.0, 300.0, 2260.0],
                [308.0, 220.0, 300.0, 2560.0],
            ],
        ),
        (
            2560.0,
            Kept::Most,
            [
                [480.0, 544.0, 560.0, 976.0],
                [480.0, 544.0, 560.0, 1536.0],
                [480.0, 544.0, 560.0, 1520.0],
                [480.0, 544.0, 560.0, 2080.0],
                [480.0, 544.0, 560.0, 1456.0],
                [480.0, 544.0, 560.0, 2016.0],
                [480.0, 544.0, 560.0, 2000.0],
                [480.0, 544.0, 560.0, 2560.0],
            ],
        ),
        (
            1600.0,
            Kept::Carried,
            [
                [308.0, 332.0, 560.0, 400.0],
                [308.0, 332.0, 560.0, 960.0],
                [308.0, 332.0, 560.0, 732.0],
                [308.0, 332.0, 560.0, 1292.0],
                [308.0, 332.0, 560.0, 708.0],
                [308.0, 332.0, 560.0, 1268.0],
                [308.0, 332.0, 560.0, 1040.0],
                [308.0, 332.0, 560.0, 1600.0],
            ],
        ),
        (
            1600.0,
            Kept::Least,
            [
                [308.0, 220.0, 300.0, 772.0],
                [308.0, 220.0, 300.0, 1072.0],
                [308.0, 220.0, 300.0, 992.0],
                [308.0, 220.0, 300.0, 1292.0],
                [308.0, 220.0, 300.0, 1080.0],
                [308.0, 220.0, 300.0, 1380.0],
                [308.0, 220.0, 300.0, 1300.0],
                [308.0, 220.0, 300.0, 1600.0],
            ],
        ),
        (
            1600.0,
            Kept::Most,
            [
                [420.0, 220.0, 560.0, 400.0],
                [420.0, 220.0, 560.0, 960.0],
                [420.0, 220.0, 560.0, 620.0],
                [420.0, 220.0, 560.0, 1180.0],
                [420.0, 220.0, 560.0, 820.0],
                [420.0, 220.0, 560.0, 1380.0],
                [420.0, 220.0, 560.0, 1040.0],
                [420.0, 220.0, 560.0, 1600.0],
            ],
        ),
        (
            1280.0,
            Kept::Carried,
            [
                [308.0, 220.0, 392.0, 360.0],
                [308.0, 220.0, 392.0, 752.0],
                [308.0, 220.0, 392.0, 580.0],
                [308.0, 220.0, 392.0, 972.0],
                [308.0, 220.0, 392.0, 668.0],
                [308.0, 220.0, 392.0, 1060.0],
                [308.0, 220.0, 392.0, 888.0],
                [308.0, 220.0, 392.0, 1280.0],
            ],
        ),
        (
            1280.0,
            Kept::Least,
            [
                [308.0, 220.0, 300.0, 452.0],
                [308.0, 220.0, 300.0, 752.0],
                [308.0, 220.0, 300.0, 672.0],
                [308.0, 220.0, 300.0, 972.0],
                [308.0, 220.0, 300.0, 760.0],
                [308.0, 220.0, 300.0, 1060.0],
                [308.0, 220.0, 300.0, 980.0],
                [308.0, 220.0, 300.0, 1280.0],
            ],
        ),
        (
            1280.0,
            Kept::Most,
            [
                [308.0, 220.0, 392.0, 360.0],
                [308.0, 220.0, 392.0, 752.0],
                [308.0, 220.0, 392.0, 580.0],
                [308.0, 220.0, 392.0, 972.0],
                [308.0, 220.0, 392.0, 668.0],
                [308.0, 220.0, 392.0, 1060.0],
                [308.0, 220.0, 392.0, 888.0],
                [308.0, 220.0, 392.0, 1280.0],
            ],
        ),
        (
            1100.5,
            Kept::Carried,
            [
                [308.0, 220.0, 392.0, 400.5],
                [308.0, 220.0, 392.0, 572.5],
                [308.0, 220.0, 392.0, 400.5],
                [308.0, 220.0, 392.0, 792.5],
                [308.0, 220.0, 392.0, 488.5],
                [308.0, 220.0, 392.0, 880.5],
                [308.0, 220.0, 392.0, 708.5],
                [308.0, 220.0, 392.0, 1100.5],
            ],
        ),
        (
            1100.5,
            Kept::Least,
            [
                [308.0, 220.0, 300.0, 492.5],
                [308.0, 220.0, 300.0, 572.5],
                [308.0, 220.0, 300.0, 492.5],
                [308.0, 220.0, 300.0, 792.5],
                [308.0, 220.0, 300.0, 580.5],
                [308.0, 220.0, 300.0, 880.5],
                [308.0, 220.0, 300.0, 800.5],
                [308.0, 220.0, 300.0, 1100.5],
            ],
        ),
        (
            1100.5,
            Kept::Most,
            [
                [308.0, 220.0, 433.0, 360.0],
                [308.0, 220.0, 433.0, 572.5],
                [308.0, 220.0, 433.0, 360.0],
                [308.0, 220.0, 433.0, 792.5],
                [308.0, 220.0, 433.0, 447.5],
                [308.0, 220.0, 433.0, 880.5],
                [308.0, 220.0, 433.0, 667.5],
                [308.0, 220.0, 433.0, 1100.5],
            ],
        ),
        (
            1024.0,
            Kept::Carried,
            [
                [308.0, 220.0, 356.0, 360.0],
                [308.0, 220.0, 356.0, 496.0],
                [308.0, 220.0, 356.0, 360.0],
                [308.0, 220.0, 356.0, 716.0],
                [308.0, 220.0, 356.0, 448.0],
                [308.0, 220.0, 356.0, 804.0],
                [308.0, 220.0, 356.0, 668.0],
                [308.0, 220.0, 356.0, 1024.0],
            ],
        ),
        (
            1024.0,
            Kept::Least,
            [
                [308.0, 220.0, 300.0, 416.0],
                [308.0, 220.0, 300.0, 496.0],
                [308.0, 220.0, 300.0, 416.0],
                [308.0, 220.0, 300.0, 716.0],
                [308.0, 220.0, 300.0, 504.0],
                [308.0, 220.0, 300.0, 804.0],
                [308.0, 220.0, 300.0, 724.0],
                [308.0, 220.0, 300.0, 1024.0],
            ],
        ),
        (
            1024.0,
            Kept::Most,
            [
                [308.0, 220.0, 356.0, 360.0],
                [308.0, 220.0, 356.0, 496.0],
                [308.0, 220.0, 356.0, 360.0],
                [308.0, 220.0, 356.0, 716.0],
                [308.0, 220.0, 356.0, 448.0],
                [308.0, 220.0, 356.0, 804.0],
                [308.0, 220.0, 356.0, 668.0],
                [308.0, 220.0, 356.0, 1024.0],
            ],
        ),
    ];

    const PANEL_TRACES: [&[[f32; 4]]; 5] = [
        &[
            [360.0, 220.0, 560.0, 360.0],
            [358.0, 220.0, 560.0, 362.0],
            [368.0, 220.0, 552.0, 360.0],
            [458.0, 220.0, 462.0, 360.0],
            [458.0, 220.0, 462.0, 360.0],
            [458.0, 220.0, 462.0, 360.0],
            [458.0, 220.0, 462.0, 360.0],
        ],
        &[
            [458.0, 640.0, 462.0, 767.03125],
            [458.0, 640.0, 462.0, 637.71875],
            [458.0, 640.0, 462.0, 559.25],
            [458.0, 640.0, 462.0, 518.96875],
            [458.0, 640.0, 462.0, 504.125],
            [308.0, 332.0, 462.0, 960.0],
            [308.0, 332.0, 462.0, 960.0],
        ],
        &[
            [308.0, 332.0, 462.0, 1089.75],
            [308.0, 332.0, 462.0, 1176.75],
            [308.0, 332.0, 462.0, 1229.5],
            [308.0, 332.0, 462.0, 1252.0],
            [308.0, 332.0, 462.0, 1252.0],
            [308.0, 332.0, 462.0, 1268.0],
            [308.0, 332.0, 462.0, 1268.0],
        ],
        &[
            [308.0, 220.0, 462.0, 394.0625],
            [308.0, 220.0, 462.0, 325.6875],
            [308.0, 220.0, 462.0, 284.25],
            [308.0, 220.0, 462.0, 262.96875],
            [308.0, 220.0, 462.0, 255.09375],
            [308.0, 220.0, 356.0, 360.0],
            [308.0, 220.0, 356.0, 360.0],
        ],
        &[
            [308.0, 220.0, 356.0, 417.28125],
            [308.0, 220.0, 356.0, 455.71875],
            [308.0, 220.0, 356.0, 479.0],
            [308.0, 220.0, 356.0, 490.96875],
            [308.0, 220.0, 356.0, 495.375],
            [308.0, 220.0, 356.0, 496.0],
            [308.0, 220.0, 356.0, 496.0],
        ],
    ];

    #[test]
    fn each_number_has_one_place_on_screen_and_one_notation() {
        let (mut app, _dir) = compared_spheres("one-place");
        caption_at_view_edge(&mut app);
        let scale = app.chain.results().fits.unwrap()[FitKind::Scaled]
            .pose
            .scale;
        assert!(
            (scale - 1.0).abs() > 0.01,
            "spheres of radius 20 and 22: {scale}"
        );
        let factor = format!("×{scale:.4}");
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        assert_eq!(
            scaled_fit_line(scale),
            format!("Scaled fit's scale: {factor}")
        );
        assert_eq!(
            painted(&out, &scaled_fit_line(scale)).len(),
            1,
            "the scale shows under Alignment with Fit details closed"
        );
        assert_eq!(painted(&out, "Fit shown: Rigid").len(), 1);
        assert_eq!(
            painted(&out, "Rigid").len(),
            2,
            "the fit is chosen on the view's bar and in the table's header, not under Alignment"
        );
        let left = painted(&out, &app.caption().unwrap())[0].left() - CAPTION_INSET.x;
        h.drag(
            &mut app,
            egui::pos2(left - 2.0, 600.0),
            egui::pos2(0.0, 600.0),
        );
        let out = h.step(&mut app, vec![]);
        let left = painted(&out, &app.caption().unwrap())[0].left() - CAPTION_INSET.x;
        assert_eq!(left.round(), CONTROLS_WIDTH.min, "the narrowest controls");
        let margin = painted(&out, "Alignment")[0].left();
        let line = painted(&out, &scaled_fit_line(scale))[0];
        assert!(
            line.right() <= left - margin,
            "the scale's line stays inside the narrowest controls: {line:?}"
        );

        h.open_group(&mut app, "Fit details");
        let out = h.step(&mut app, vec![]);
        let texts = painted_texts(&out);
        let count = |want: &dyn Fn(&str) -> bool| texts.iter().filter(|(t, _)| want(t)).count();
        assert_eq!(
            count(&|t| t.contains(&factor)),
            1,
            "one scale factor on screen"
        );
        let voxel = app.chain.results().comparisons.unwrap().key.voxel;
        let voxel = notation::number(f64::from(voxel), Unit::Length);
        let shown: Vec<_> = texts.iter().filter(|(t, _)| t.contains(&voxel)).collect();
        assert_eq!(
            shown.len(),
            2,
            "the voxel size box and the overlap note read alike: {shown:?}"
        );
        for label in [
            "Rotation",
            "Translation x",
            "Translation y",
            "Translation z",
            "Centroid offset",
            ICP_RMS_LABEL,
            "Start",
        ] {
            assert_eq!(
                painted(&out, label).len(),
                1,
                "{label}: under Fit details only"
            );
        }
        for label in [
            "Mean surface distance (ASSD), µm",
            "Hausdorff 95 %, µm",
            "Dice",
            "Jaccard",
        ] {
            assert_eq!(painted(&out, label).len(), 1, "{label}: in Numbers");
        }
        for gone in ["Scale", "Fit scale", "Fit rotation", "Fit translation"] {
            assert!(painted(&out, gone).is_empty(), "{gone} is no longer shown");
        }
        let starts_with_digit = |t: &str| t.starts_with(|c: char| c.is_ascii_digit());
        assert_eq!(
            count(&|t| starts_with_digit(t) && t.ends_with('°')),
            3,
            "each fit's rotation in degrees"
        );
        assert_eq!(count(&|t| t.ends_with(" µm³")), 2, "WT and KO volumes");
        assert_eq!(count(&|t| t.ends_with(" µm²")), 2, "WT and KO areas");
        for (t, _) in &texts {
            let exponent = t
                .as_bytes()
                .windows(2)
                .any(|w| w[0].is_ascii_digit() && w[1] == b'e');
            assert!(!exponent && !t.contains('^') && !t.contains("deg"), "{t:?}");
        }

        let csv = app.csv_request().expect("results are ready");
        let names: Vec<_> = csv.rows.iter().map(|r| r.name).collect();
        for name in [
            "fit_scale",
            "fit_rotation_deg",
            "fit_translation",
            "icp_rms",
        ] {
            assert!(names.contains(&name), "the CSV keeps {name}: {names:?}");
        }
    }

    #[test]
    fn long_names_and_units_fit_the_panels_and_leave_the_view_its_share() {
        let dir = TempDir::new("long-names");
        let long = "8_AutoF_Topro_NeurF_0point8_filtered.ome_object-7836_from_a_collaborator";
        let wt = write_sphere(&dir, &format!("{long}_wt.stl"), Vec3::ZERO, 20.0);
        let ko = write_sphere(&dir, &format!("{long}_ko.stl"), Vec3::X, 22.0);
        let mut app = CompareApp {
            units: "micrometres".into(),
            ..stepped_app()
        };
        app.open(Role::Wt, wt);
        app.open(Role::Ko, ko);
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.chain.results().comparisons.is_some() && settled(x)
        });
        let nudge = Nudge {
            rot_deg: [5.0, 0.0, 0.0],
            shift: [0.0; 3],
        };
        app.set_nudge(FitKind::Rigid, nudge);
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.chain
                .results()
                .comparisons
                .is_some_and(|c| c.key.nudged[FitKind::Rigid])
                && settled(x)
        });
        app.look.surface_pattern = SurfacePattern::Stripes;
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        for group in ["Units: micrometres", "Fit details", "Colours", "Setups"] {
            h.open_group(&mut app, group);
        }
        let toolbar_inset = VIEW_BUTTONS_INSET + h.ctx.global_style().spacing.button_padding.x;
        for view in ViewMode::ALL {
            app.look.view = view;
            h.step(&mut app, vec![]);
            let out = h.step(&mut app, vec![]);
            let right = painted(&out, "Help")[0].right() + toolbar_inset;
            let left = painted(&out, &app.caption().unwrap())[0].left() - CAPTION_INSET.x;
            assert!(
                right - left >= 0.6 * HARNESS_WINDOW.x,
                "{view:?}: the view spans {left}..{right}"
            );
            let texts = painted_texts(&out);
            for (text, r) in &texts {
                let inside = if r.center().x < left {
                    r.right() <= left + 1.0
                } else {
                    r.center().x < right || r.right() <= HARNESS_WINDOW.x + 1.0
                };
                assert!(inside, "{view:?}: {text:?} runs past its panel: {r:?}");
            }
            assert!(
                texts.iter().any(|(t, _)| t.starts_with("phenomesh-")
                    && t.contains('…')
                    && t.ends_with("_wt.stl")),
                "{view:?}: the WT name keeps its start and end"
            );
            assert_eq!(
                painted(&out, "Rigid (nudged)").len(),
                2,
                "both tables' headers"
            );
        }
    }

    #[test]
    fn the_view_turns_from_the_first_pixel_of_a_drag() {
        let dir = TempDir::new("first-pixel");
        let mut app = stepped_app();
        app.open(Role::Wt, write_sphere(&dir, "wt.stl", Vec3::ZERO, 20.0));
        app.open(Role::Ko, write_sphere(&dir, "ko.stl", Vec3::X, 22.0));
        pump_until(&mut app, Duration::from_secs(60), compared_and_settled);
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let at = egui::pos2(HARNESS_WINDOW.x / 2.0, HARNESS_WINDOW.y / 2.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let yaw = app.camera.yaw;
        h.step(&mut app, vec![egui::Event::PointerMoved(at)]);
        h.step(&mut app, vec![button(at, true)]);
        for x in [2.0, 4.0] {
            h.step(
                &mut app,
                vec![egui::Event::PointerMoved(at + egui::vec2(x, 0.0))],
            );
        }
        h.step(&mut app, vec![button(at + egui::vec2(4.0, 0.0), false)]);
        let turned = (yaw - app.camera.yaw).rem_euclid(std::f32::consts::TAU);
        assert!(
            (turned - 4.0 * super::camera::ORBIT_RAD_PER_PX).abs() < 1e-5,
            "a 4 px drag turned the view {turned} rad"
        );
    }

    #[test]
    fn long_regions_and_atlas_lines_fit_the_controls_and_leave_the_view_its_share() {
        let root = TempDir::new("long-regions");
        let region = "CA_—_Ammon's_horn_field_one_stratum_pyramidale_and_its_neighbours";
        let obj_in = |name: &str, r: f32| {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let sample = format!("/lab/data/cohort_a/{name}/2_AutoF_Topro_NeurF_0point8_filtered");
            let json = format!(
                r#"{{"schema": "pleiad.anatomy3d.scene/v1",
                    "atlas_identity": "perens_lsfm_mouse_20um:1.2",
                    "node_ids": [375, 726], "sample_dirs": ["{sample}"]}}"#
            );
            std::fs::write(dir.join("scene.json"), json).unwrap();
            write_pleiad_obj(&dir, "animal.obj", &[(region, sphere_mesh(Vec3::ZERO, r))])
        };
        let mut app = stepped_app();
        app.open(Role::Wt, obj_in("WT", 20.0));
        app.open(Role::Ko, obj_in("KO", 22.0));
        pump_until(&mut app, Duration::from_secs(60), compared_and_settled);
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        let right = painted(&out, "Help")[0].right()
            + VIEW_BUTTONS_INSET
            + h.ctx.global_style().spacing.button_padding.x;
        let left = painted(&out, &app.caption().unwrap())[0].left() - CAPTION_INSET.x;
        assert!(
            right - left >= 0.6 * HARNESS_WINDOW.x,
            "the view spans {left}..{right}"
        );
        for (text, r) in painted_texts(&out) {
            if r.center().x < left {
                assert!(
                    r.right() <= left + 1.0,
                    "{text:?} runs past the controls: {r:?}"
                );
            }
        }
        let texts = painted_texts(&out);
        assert!(
            texts
                .iter()
                .any(|(t, _)| t.starts_with("Region: CA") && t.contains('…')),
            "the region line is cut, not dropped"
        );
    }

    fn sideways_scroll_bar(ctx: &egui::Context) -> Option<egui::Rect> {
        let rect =
            |id| egui::containers::panel::PanelState::load(ctx, egui::Id::new(id)).map(|p| p.rect);
        let scrolled = rect("left_panel")?.with_max_y(rect("save_buttons")?.top());
        let bar = ctx.global_style().spacing.scroll.bar_width;
        ctx.viewport(|vp| {
            let widgets = vp.prev_pass.widgets.get_layer(egui::LayerId::background());
            widgets.map(|w| w.rect).find(|r| {
                scrolled.contains_rect(*r)
                    && r.height() <= bar
                    && r.bottom() >= scrolled.bottom() - bar
                    && r.width() > scrolled.width() / 2.0
            })
        })
    }

    fn slider_track(h: &Harness, out: &egui::FullOutput, name: &str) -> egui::Rect {
        let names = painted(out, name);
        assert_eq!(names.len(), 1, "{name}: {names:?}");
        let (under, column) = (names[0].bottom(), names[0].left());
        h.ctx
            .viewport(|vp| {
                vp.prev_pass
                    .widgets
                    .get_layer(egui::LayerId::background())
                    .filter(|w| {
                        w.sense.senses_drag()
                            && w.rect.top() >= under
                            && w.rect.x_range().contains(column)
                    })
                    .map(|w| w.rect)
                    .min_by(|a, b| {
                        (a.top(), a.left())
                            .partial_cmp(&(b.top(), b.left()))
                            .unwrap()
                    })
            })
            .unwrap_or_else(|| panic!("no slider under {name}"))
    }

    #[test]
    fn each_size_slider_spans_the_range_of_its_size() {
        let (mut app, _dir) = compared_spheres("slider-spans");
        app.look.view = ViewMode::Nested;
        app.look.surface_pattern = SurfacePattern::Stripes;
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        h.open_group(&mut app, "Glyph details");
        for option in SizeOption::ALL {
            for (x, end) in [(HARNESS_WINDOW.x, 1), (0.0, 0)] {
                let out = h.step(&mut app, vec![]);
                let track = slider_track(&h, &out, option.label());
                h.drag(&mut app, track.center(), egui::pos2(x, track.center().y));
                let range = app.size_range(option).unwrap();
                let end = [range.0, range.1][end];
                let set = app.look.sizes.length(option, &app.bases()).unwrap();
                assert!(
                    set.user().is_some_and(|length| near(length, end, 1e-6)),
                    "{option:?} set to {set:?} at the end of {range:?}"
                );
            }
        }
    }

    #[test]
    fn both_panel_edges_resize_from_the_view_side_too() {
        let (mut app, _dir) = compared_spheres("panel-edges");
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let rect = |h: &Harness, id: &str| {
            egui::containers::panel::PanelState::load(&h.ctx, egui::Id::new(id))
                .unwrap()
                .rect
        };
        let camera = app.camera;
        let y = 0.5 * HARNESS_WINDOW.y;
        let left = rect(&h, "left_panel").right();
        h.drag(
            &mut app,
            egui::pos2(left + 5.0, y),
            egui::pos2(left + 20.0, y),
        );
        assert_eq!(
            rect(&h, "left_panel").right(),
            left + 20.0,
            "the edge follows the pointer"
        );
        let right = rect(&h, "numbers_panel").left();
        h.drag(
            &mut app,
            egui::pos2(right - 5.0, y),
            egui::pos2(right - 20.0, y),
        );
        assert_eq!(rect(&h, "numbers_panel").left(), right - 20.0);
        assert_eq!(app.camera, camera, "the view did not turn");
    }

    #[test]
    fn the_save_buttons_stay_in_view_however_far_the_controls_scroll() {
        let (mut app, _dir) = compared_spheres("pinned-saves");
        app.exports.status = Some(Outcome::Failed("Could not render the 3D view.".into()));
        let window = egui::vec2(MIN_WINDOW_SIZE[0], MIN_WINDOW_SIZE[1]);
        let mut h = Harness::sized(window);
        h.step(&mut app, vec![]);
        let saves = [
            "Save 3D view…",
            "Save figure panel…",
            "Save numbers…",
            "Save meshes…",
            "Error: Could not render the 3D view.",
        ];
        let places = |out: &egui::FullOutput| {
            saves.map(|text| {
                let found = painted(out, text);
                assert_eq!(found.len(), 1, "{text}");
                found[0]
            })
        };
        let out = h.step(&mut app, vec![]);
        assert_eq!(
            painted(&out, "Files").len(),
            1,
            "the controls start at the top"
        );
        let pinned = places(&out);
        for (text, r) in saves.iter().zip(pinned) {
            assert!(r.bottom() <= window.y, "{text} is in the window: {r:?}");
        }

        h.step(
            &mut app,
            vec![egui::Event::PointerMoved(egui::pos2(100.0, 300.0))],
        );
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Page,
            delta: egui::vec2(0.0, -50.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        };
        h.step(&mut app, vec![wheel]);
        for _ in 0..30 {
            h.step(&mut app, vec![]);
        }
        let out = h.step(&mut app, vec![]);
        assert!(painted(&out, "Files").is_empty(), "scrolled away");
        assert_eq!(painted(&out, "Setups").len(), 1, "scrolled to the end");
        assert_eq!(
            places(&out),
            pinned,
            "the save buttons and their message held still"
        );
    }

    fn let_the_controls_reach_their_max(app: &mut CompareApp) {
        app.show_numbers = false;
    }

    #[test]
    fn the_controls_never_scroll_sideways() {
        let (mut app, _dir) = compared_spheres("no-sideways");
        let_the_controls_reach_their_max(&mut app);
        let nudge = Nudge {
            rot_deg: [-45.0, 30.5, -15.0],
            shift: [-12.5, 8.25, -3.0],
        };
        app.set_nudge(FitKind::Rigid, nudge);
        pump_until(&mut app, Duration::from_secs(60), |x| {
            x.chain
                .results()
                .comparisons
                .is_some_and(|c| c.key.nudged[FitKind::Rigid])
                && settled(x)
        });
        app.look.surface_pattern = SurfacePattern::Stripes;
        app.look.palette.lines = LineMode::Fixed(DEFAULT_FIXED_LINE);
        app.look.export_size = ExportSize::Custom(export::PNG_PRESETS[0].size());
        let setup = "Cortex, left hemisphere, rigid fit, figure 2b";
        assert_eq!(app.save_setup_as(setup), SaveOutcome::Saved);
        app.setups.select(Some(setup.into()));
        app.setups.start_rename();
        app.request_setup_update(setup);
        assert!(app.setups.confirm().is_some(), "Update asks first");
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        for group in ["Units: µm", "Fit details", "Colours", "Setups"] {
            h.open_group(&mut app, group);
        }
        let panel_width = |h: &Harness| {
            egui::containers::panel::PanelState::load(&h.ctx, egui::Id::new("left_panel"))
                .unwrap()
                .rect
                .width()
        };
        assert_eq!(panel_width(&h), CONTROLS_WIDTH.default);
        let y = 0.5 * HARNESS_WINDOW.y;
        let mut overflowing = Vec::new();
        for width in (CONTROLS_WIDTH.min as u16..=CONTROLS_WIDTH.max as u16).map(f32::from) {
            let edge = panel_width(&h);
            if edge != width {
                h.drag(&mut app, egui::pos2(edge - 2.0, y), egui::pos2(width, y));
            }
            assert_eq!(panel_width(&h), width, "dragged to {width}");
            for view in ViewMode::ALL {
                app.look.view = view;
                for _ in 0..3 {
                    h.step(&mut app, vec![]);
                }
                if let Some(bar) = sideways_scroll_bar(&h.ctx) {
                    overflowing.push(format!("{width} pt, {view:?}: {bar:?}"));
                }
            }
        }
        assert!(
            overflowing.is_empty(),
            "the controls scroll sideways at {} widths and views:\n{}",
            overflowing.len(),
            overflowing.join("\n")
        );
    }

    #[derive(Clone, Copy)]
    enum Scroll {
        ToTop,
        ToEnd,
        Down(f32),
    }

    #[derive(Clone, Copy)]
    enum Input<'a> {
        Click(&'a str),
        ScrollControls(Scroll),
        ScrollManual(Scroll),
        Press(egui::Key),
        Hold(&'a [egui::HoveredFile]),
    }

    fn scroll_to_group_and_open(
        shoot: &mut impl FnMut(&mut CompareApp, &str, usize, &[Input]) -> egui::FullOutput,
        ctx: &egui::Context,
        app: &mut CompareApp,
        name: &str,
        frames: usize,
        title: &str,
    ) {
        let controls = egui::containers::panel::PanelState::load(ctx, egui::Id::new("left_panel"))
            .expect("the controls are shown")
            .rect;
        let in_controls = |out: &egui::FullOutput| {
            painted_texts(out)
                .into_iter()
                .filter(|(_, at)| controls.contains(at.center()))
                .collect::<Vec<_>>()
        };
        let mut out = shoot(app, name, 1, &[Input::ScrollControls(Scroll::ToTop)]);
        let first_line = in_controls(&out)
            .iter()
            .map(|(_, at)| at.top())
            .fold(f32::INFINITY, f32::min);
        let half_the_controls = Scroll::Down(controls.height() / 2.0);
        let found = loop {
            if let Some(at) = painted(&out, title).first() {
                break *at;
            }
            let before = in_controls(&out);
            out = shoot(app, name, 1, &[Input::ScrollControls(half_the_controls)]);
            assert_ne!(in_controls(&out), before, "{title} is not in the controls");
        };
        let to_the_first_line = Scroll::Down(found.top() - first_line);
        let out = shoot(app, name, 1, &[Input::ScrollControls(to_the_first_line)]);
        let header = painted(&out, title)[0];
        if group_is_open(ctx, header) {
            shoot(app, name, frames, &[]);
        } else {
            shoot(app, name, frames, &[Input::Click(title)]);
        }
    }

    fn group_is_open(ctx: &egui::Context, title: egui::Rect) -> bool {
        let header = ctx.viewport_for(egui::ViewportId::ROOT, |viewport| {
            viewport
                .prev_pass
                .widgets
                .layers()
                .flat_map(|(_, widgets)| widgets)
                .filter(|w| w.sense.senses_click() && w.rect.contains(title.center()))
                .min_by(|a, b| a.rect.area().total_cmp(&b.rect.area()))
                .map(|w| w.id)
        });
        header
            .and_then(|id| egui::collapsing_header::CollapsingState::load(ctx, id))
            .is_some_and(|group| group.is_open())
    }

    #[test]
    #[ignore = "renders the UI to PNGs; run scripts/ui-screenshots.sh"]
    fn ui_screenshots() {
        use Input::{Click, Hold, Press, ScrollControls, ScrollManual};
        let out_dir = std::path::PathBuf::from(
            std::env::var("PHENOMESH_UI_SHOTS").unwrap_or_else(|_| "target/ui-shots".into()),
        );
        std::fs::create_dir_all(&out_dir).unwrap();
        let env_f32 = |key: &str, default: f32| {
            std::env::var(key)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(default)
        };
        let ppp_env = env_f32("PHENOMESH_UI_PPP", 1.0);
        let rs = render::headless_render_state().expect("gpu");
        let dir = TempDir::new("ui-shots");
        let example = crate::test_support::example_stl().expect("example");
        let wt_path = dir.join(example.file_name().unwrap());
        std::fs::copy(&example, &wt_path).unwrap();
        let mut ko = crate::stl::read_stl(&wt_path).unwrap();
        let c = ko.positions.iter().copied().sum::<Vec3>() / ko.positions.len() as f32;
        for p in &mut ko.positions {
            let d = *p - c;
            *p = c + d * 0.96 + Vec3::new(0.0, 0.0, 0.02 * d.x.max(0.0));
        }
        let ko_path = dir.join("ko.stl");
        crate::stl::write_stl_binary(&ko_path, &ko).unwrap();

        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut frame = eframe::Frame::_new_kittest();
        frame.wgpu_render_state = Some(rs.clone());
        let mut app = CompareApp::default();
        let mut time = 0.0;
        let (w, h) = (
            env_f32("PHENOMESH_UI_WIDTH", 1600.0) as u32,
            env_f32("PHENOMESH_UI_HEIGHT", 1000.0) as u32,
        );
        let (wp, hp) = ((w as f32 * ppp_env) as u32, (h as f32 * ppp_env) as u32);
        let wheel = |over: egui::Pos2, scroll: Scroll| {
            let (unit, up) = match scroll {
                Scroll::ToTop => (egui::MouseWheelUnit::Page, 50.0),
                Scroll::ToEnd => (egui::MouseWheelUnit::Page, -50.0),
                Scroll::Down(points) => (egui::MouseWheelUnit::Point, -points),
            };
            [
                egui::Event::PointerMoved(over),
                egui::Event::MouseWheel {
                    unit,
                    delta: egui::vec2(0.0, up),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let mut shoot = |app: &mut CompareApp, name: &str, frames: usize, inputs: &[Input]| {
            let mut last = None;
            let mut clicks = Vec::new();
            let mut events = Vec::new();
            let mut held: &[egui::HoveredFile] = &[];
            for input in inputs {
                match *input {
                    Input::Click(text) => clicks.push(text),
                    Input::ScrollControls(scroll) => {
                        events.extend(wheel(egui::pos2(150.0, h as f32 / 2.0), scroll));
                    }
                    Input::ScrollManual(scroll) => {
                        let manual = egui::containers::panel::PanelState::load(
                            &ctx,
                            egui::Id::new("manual_panel"),
                        )
                        .expect("the manual is open")
                        .rect;
                        events.extend(wheel(manual.center(), scroll));
                    }
                    Input::Press(key) => {
                        // Down and up again: a key still down would make the next press a repeat.
                        events.extend([true, false].map(|pressed| egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed,
                            repeat: false,
                            modifiers: egui::Modifiers::NONE,
                        }));
                    }
                    Input::Hold(files) => held = files,
                }
            }
            let mut clicks = clicks.into_iter();
            let mut next_click = clicks.next();
            // The pointer moves a frame before it presses: in the press's own frame, the jump
            // would count as a drag and scroll the controls by it.
            let mut press = None;
            let mut release = None;
            let mut settling = inputs
                .iter()
                .any(|input| matches!(input, Input::ScrollControls(_) | Input::ScrollManual(_)));
            let mut frame_no = 0;
            let mut looked = 0;
            while frame_no < frames
                || settling
                || next_click.is_some()
                || press.is_some()
                || release.is_some()
            {
                frame_no += 1;
                time += 1.0 / 60.0;
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(w as f32, h as f32),
                    )),
                    time: Some(time),
                    events: std::mem::take(&mut events),
                    hovered_files: held.to_vec(),
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(ppp_env);
                let out = ctx.run_ui(input, |ui| {
                    use eframe::App as _;
                    app.logic(ui.ctx(), &mut frame);
                    app.ui(ui, &mut frame);
                });
                {
                    let mut r = rs.renderer.write();
                    for (id, delta) in &out.textures_delta.set {
                        r.update_texture(&rs.device, &rs.queue, *id, delta);
                    }
                }
                let button = |pos, pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                if let Some(at) = release.take() {
                    events.push(button(at, false));
                    frame_no = 0;
                    settling = true;
                } else if let Some(at) = press.take() {
                    events.push(button(at, true));
                    release = Some(at);
                } else if settling {
                    assert!(
                        frame_no < MOST_FRAMES_TO_SETTLE,
                        "{name}: the window still moves"
                    );
                    settling = asks_for_the_next_frame(&out);
                } else if let Some(text) = next_click {
                    looked += 1;
                    if let Some(r) = painted(&out, text).first() {
                        let at = r.center();
                        events.push(egui::Event::PointerMoved(at));
                        press = Some(at);
                    }
                    if press.is_some() || looked > 5 {
                        next_click = clicks.next();
                        looked = 0;
                    }
                }
                last = Some(out);
            }
            let out = last.unwrap();
            let ppp = out.pixels_per_point;
            let prims = ctx.tessellate(out.shapes.clone(), ppp);
            let desc = egui_wgpu::ScreenDescriptor {
                size_in_pixels: [wp, hp],
                pixels_per_point: ppp,
            };
            let tex = rs.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: wp,
                    height: hp,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = tex.create_view(&Default::default());
            let mut enc = rs.device.create_command_encoder(&Default::default());
            {
                let mut r = rs.renderer.write();
                let cmds = r.update_buffers(&rs.device, &rs.queue, &mut enc, &prims, &desc);
                rs.queue.submit(cmds);
                let mut pass = enc
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: None,
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            resolve_target: None,
                            depth_slice: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    })
                    .forget_lifetime();
                r.render(&mut pass, &prims, &desc);
            }
            let row = 4 * wp;
            let padded = row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
                * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let buf = rs.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(padded) * u64::from(hp),
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded),
                        rows_per_image: Some(hp),
                    },
                },
                wgpu::Extent3d {
                    width: wp,
                    height: hp,
                    depth_or_array_layers: 1,
                },
            );
            rs.queue.submit(std::iter::once(enc.finish()));
            let slice = buf.slice(..);
            slice.map_async(wgpu::MapMode::Read, |_| {});
            rs.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let data = slice.get_mapped_range();
            let mut px = Vec::new();
            for line in data.chunks_exact(padded as usize) {
                px.extend_from_slice(&line[..row as usize]);
            }
            image::RgbaImage::from_raw(wp, hp, px)
                .unwrap()
                .save(out_dir.join(format!("{name}.png")))
                .unwrap();
            let panel_width = |id: &str| {
                egui::containers::panel::PanelState::load(&ctx, egui::Id::new(id))
                    .map_or(0.0, |p| p.rect.width())
            };
            let line = format!(
                "{name}: 3D view {}x{} px of {wp}x{hp} ({:.0}% of the width); \
                 controls {:.0} pt, numbers {:.0} pt\n",
                app.view_px[0],
                app.view_px[1],
                100.0 * app.view_px[0] as f32 / wp as f32,
                panel_width("left_panel"),
                if app.show_numbers {
                    panel_width("numbers_panel")
                } else {
                    0.0
                },
            );
            let log = out_dir.join("view-sizes.txt");
            let mut text = std::fs::read_to_string(&log).unwrap_or_default();
            text = text
                .lines()
                .filter(|l| !l.starts_with(&format!("{name}:")))
                .map(|l| format!("{l}\n"))
                .collect();
            text.push_str(&line);
            std::fs::write(&log, text).unwrap();
            out
        };
        shoot(&mut app, "1-start", 3, &[]);
        app.show_method = true;
        shoot(&mut app, "1b-method", 30, &[]);
        app.show_method = false;
        app.show_manual = true;
        shoot(&mut app, "1c-manual", 30, &[]);
        let most_of_a_window = Scroll::Down(0.9 * h as f32);
        shoot(
            &mut app,
            "1c-manual-lists",
            30,
            &[ScrollManual(most_of_a_window)],
        );
        shoot(
            &mut app,
            "1c-manual-keys",
            30,
            &[ScrollManual(Scroll::ToEnd)],
        );
        shoot(&mut app, "1c-manual", 30, &[ScrollManual(Scroll::ToTop)]);
        app.show_manual = false;
        app.recent = vec![RecentPair(
            [&wt_path, &ko_path].map(|p| Opened::new(p, None)),
        )];
        shoot(&mut app, "1d-start-last-pair", 3, &[]);
        app.recent.clear();
        let pair = [&wt_path, &ko_path].map(|p| egui::HoveredFile {
            path: Some(p.clone()),
            ..Default::default()
        });
        shoot(&mut app, "1b-drop-hint", 3, &[Hold(&pair)]);
        app.open(Role::Wt, wt_path);
        app.open(Role::Ko, ko_path);
        shoot(&mut app, "2-loading", 3, &[]);
        pump_until(&mut app, Duration::from_secs(300), |x| {
            x.chain.results().comparisons.is_some() && settled(x)
        });
        shoot(&mut app, "3-overlay", 4, &[]);
        app.show_manual = true;
        shoot(&mut app, "3b-manual", 30, &[]);
        app.show_manual = false;
        app.look.view = ViewMode::Distance;
        shoot(&mut app, "4-distance", 4, &[]);
        app.look.view = ViewMode::Thickness;
        shoot(&mut app, "5-thickness", 2, &[]);
        pump_until(&mut app, Duration::from_secs(300), settled);
        shoot(&mut app, "5-thickness", 4, &[]);
        app.look.view = ViewMode::Nested;
        shoot(&mut app, "6-nested", 2, &[]);
        pump_until(&mut app, Duration::from_secs(300), nested_ready);
        shoot(&mut app, "6-nested", 4, &[]);
        app.screenshot_request(&rs)
            .expect("3D view PNG")
            .write(&out_dir.join("6-nested-saved-3d-view.png"))
            .unwrap();
        app.look.view = ViewMode::Distance;
        shoot(&mut app, "4b-distance-markers", 4, &[]);
        app.screenshot_request(&rs)
            .expect("3D view PNG")
            .write(&out_dir.join("4b-distance-markers-saved-3d-view.png"))
            .unwrap();
        app.look.view = ViewMode::Nested;
        app.show_numbers = false;
        shoot(&mut app, "7-numbers-hidden", 30, &[]);
        app.show_numbers = true;
        app.look.view = ViewMode::Distance;
        app.look.surface_pattern = SurfacePattern::Stripes;
        let groups = ["Units: µm", "Fit details", "Colours", "Setups"].map(Click);
        shoot(&mut app, "8-groups-open", 30, &groups);
        app.chain.select_fit(FitKind::Scaled);
        pump_until(&mut app, Duration::from_secs(300), settled);
        shoot(&mut app, "9-scaled", 30, &[]);
        let save_pngs = |app: &mut CompareApp, name: &str| {
            let shot = app.screenshot_request(&rs).expect("3D view PNG");
            shot.write(&out_dir.join(format!("{name}-saved-3d-view.png")))
                .unwrap();
            let figure = app.figure_request(&rs).expect("figure panel");
            figure
                .write(&out_dir.join(format!("{name}-saved-figure.png")))
                .unwrap();
        };
        app.look.export_size = ExportSize::Preset(export::PNG_PRESETS[0]);
        shoot(&mut app, "10a-4x3-not-previewed", 30, &[]);
        app.show_frame = true;
        shoot(&mut app, "10-viewfinder-4x3", 30, &[]);
        save_pngs(&mut app, "10-viewfinder-4x3");
        app.look.export_size = ExportSize::Preset(export::PNG_PRESETS[2]);
        app.show_numbers = false;
        shoot(&mut app, "11-viewfinder-1x1-numbers-hidden", 30, &[]);
        save_pngs(&mut app, "11-viewfinder-1x1-numbers-hidden");
        app.look.export_size = ExportSize::Custom(PngSize::new(512, 384).unwrap());
        app.look.checkerboard = true;
        shoot(&mut app, "12-viewfinder-512x384-checker", 30, &[]);
        save_pngs(&mut app, "12-viewfinder-512x384-checker");
        app.look.export_size = ExportSize::Custom(PngSize::new(256, 256).unwrap());
        shoot(&mut app, "12b-viewfinder-256x256-checker", 30, &[]);
        save_pngs(&mut app, "12b-viewfinder-256x256-checker");
        app.look.checkerboard = false;
        app.show_frame = false;
        app.show_numbers = true;
        app.chain.select_fit(FitKind::Rigid);
        pump_until(&mut app, Duration::from_secs(300), settled);
        app.look.export_size = ExportSize::Custom(export::PNG_PRESETS[0].size());
        assert_eq!(app.save_setup_as("Figure 2"), SaveOutcome::Saved);
        app.setups.select(Some("Figure 2".into()));
        let to_end = ScrollControls(Scroll::ToEnd);
        scroll_to_group_and_open(&mut shoot, &ctx, &mut app, "13-controls-end", 30, "Setups");
        shoot(&mut app, "13-controls-end", 30, &[to_end]);
        scroll_to_group_and_open(
            &mut shoot,
            &ctx,
            &mut app,
            "13b-fit-details",
            30,
            "Fit details",
        );
        scroll_to_group_and_open(
            &mut shoot,
            &ctx,
            &mut app,
            "14-diverging-menu",
            30,
            "Colours",
        );
        shoot(&mut app, "14-diverging-menu", 10, &[Click("Red–Blue")]);
        let close_the_diverging_menu = Click("Alignment");
        shoot(
            &mut app,
            "15-png-size-menu",
            10,
            &[close_the_diverging_menu],
        );
        shoot(&mut app, "15-png-size-menu", 60, &[to_end]);
        shoot(&mut app, "15-png-size-menu", 10, &[Click("Custom")]);
        app.chain.select_fit(FitKind::Scaled);
        pump_until(&mut app, Duration::from_secs(300), settled);
        let close_the_size_menu = Click("Export");
        let inputs = [to_end, close_the_size_menu, Click("Figure panel preview")];
        shoot(&mut app, "16-figure-preview", 30, &inputs);
        shoot(&mut app, "16-figure-preview", 30, &[to_end]);
        app.show_controls = false;
        shoot(&mut app, "17-controls-hidden", 30, &[]);
        app.show_controls = true;
        shoot(&mut app, "18-help-menu", 10, &[Click("Help")]);
        app.example_dir = Some(dir.to_path_buf());
        shoot(&mut app, "19-demo-00", 10, &[Click("Help")]);
        app.start_demo(&ctx);
        let moments = [
            (1, 60),
            (2, 80),
            (3, 80),
            (4, 50),
            (5, 100),
            (6, 40),
            (7, 30),
            (9, 70),
            (13, 130),
            (16, 150),
            (18, 110),
            (20, 60),
            (21, 30),
            (23, 60),
            (24, 90),
            (25, 60),
        ];
        let waiting = "19-demo-waiting";
        for (n, frames) in moments {
            while app.demo.running() && app.demo.step().is_none_or(|s| s < n) {
                shoot(&mut app, waiting, 5, &[]);
            }
            shoot(&mut app, &format!("19-demo-{n:02}"), frames, &[]);
            if n == 9 {
                shoot(
                    &mut app,
                    "19-demo-09-paused",
                    20,
                    &[Press(egui::Key::Space)],
                );
                shoot(&mut app, waiting, 5, &[Press(egui::Key::Space)]);
            }
        }
        while app.demo.running() {
            shoot(&mut app, waiting, 5, &[]);
        }
        app.show_manual = false;
        app.example_dir = None;
        app.try_example();
        shoot(&mut app, "20-example-question", 10, &[]);
        shoot(&mut app, waiting, 10, &[Click("Cancel")]);
        app.names = SurfaceNames::new("Control", "Mutant");
        shoot(&mut app, "20-own-pair-before", 10, &[]);
        app.start_demo(&ctx);
        shoot(&mut app, "20-own-pair-example-opening", 2, &[]);
        while app.demo.running() && app.demo.step().is_none_or(|s| s < 2) {
            shoot(&mut app, waiting, 5, &[]);
        }
        shoot(&mut app, "20-own-pair-tour", 20, &[]);
        shoot(
            &mut app,
            "20-own-pair-back",
            10,
            &[Press(egui::Key::Escape)],
        );
        app.names = SurfaceNames::default();
        let _ = std::fs::remove_file(out_dir.join(format!("{waiting}.png")));
        let movie = out_dir.join("21-movie.mp4");
        app.dialogs = FileDialogs::Answer(Some(movie.clone()));
        app.save(ExportKind::Movie, &ctx, Some(&rs));
        shoot(&mut app, "21-movie-saving", 2, &[]);
        pump_until(&mut app, Duration::from_secs(120), |a| {
            !a.exports.any_busy()
        });
        shoot(&mut app, "21-movie-saved", 10, &[]);
        let read = export::read_mp4(&std::fs::read(&movie).unwrap());
        for i in [0, 18, 45] {
            image::RgbImage::from_raw(read.size[0], read.size[1], read.pictures[i].clone())
                .expect("a picture")
                .save(out_dir.join(format!("21-movie-picture-{i:02}.png")))
                .unwrap();
        }
    }

    #[test]
    fn a_small_png_is_called_small_beside_the_save_buttons() {
        let (mut app, _dir) = compared_spheres("small-png-line");
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let crowd = "small: labels may cover the surfaces";
        let line = |out: &egui::FullOutput| {
            painted_texts(out)
                .into_iter()
                .map(|(text, _)| text)
                .find(|text| text.starts_with("PNGs: "))
                .expect("the line by the Save buttons")
        };
        let out = h.step(&mut app, vec![]);
        assert!(!line(&out).contains(crowd), "{}", line(&out));
        app.look.export_size = ExportSize::Custom(PngSize::new(256, 256).unwrap());
        let out = h.step(&mut app, vec![]);
        assert!(
            line(&out).ends_with(crowd),
            "the warning under Export is repeated where the saving is done: {}",
            line(&out)
        );
    }

    #[test]
    fn a_radio_group_too_wide_for_its_row_stacks_under_its_label() {
        let (mut app, _dir) = compared_spheres("radio-stack");
        app.look.view = ViewMode::Nested;
        let options = NestedMode::ALL.map(NestedMode::label);
        let places = |h: &mut Harness, app: &mut CompareApp| {
            for _ in 0..3 {
                h.step(app, vec![]);
            }
            let out = h.step(app, vec![]);
            (
                leftmost(&out, "Style:"),
                options.map(|option| leftmost(&out, option)),
            )
        };
        let mut h = Harness::new();
        let (label, [first, second]) = places(&mut h, &mut app);
        assert!(
            first.left() > label.right() && second.left() > first.right(),
            "one row: {label:?} {first:?} {second:?}"
        );
        assert!((first.center().y - second.center().y).abs() < 1.0);
        app.look.view = ViewMode::Thickness;
        app.names = SurfaceNames::new("Wild type control", "Knockout mutant");
        for _ in 0..3 {
            h.step(&mut app, vec![]);
        }
        let out = h.step(&mut app, vec![]);
        let label = leftmost(&out, "Show:");
        let difference = app.names.fill("Difference ({1} − {2})");
        let rows: Vec<egui::Rect> = [
            app.names.of(Role::Wt),
            app.names.of(Role::Ko),
            difference.as_str(),
        ]
        .into_iter()
        .map(|option| {
            painted(&out, option)
                .into_iter()
                .filter(|r| r.top() > label.top() && r.top() < label.bottom() + 120.0)
                .min_by(|a, b| a.left().total_cmp(&b.left()))
                .unwrap_or_else(|| panic!("{option:?} is not under Show:"))
        })
        .collect();
        for pair in rows.windows(2) {
            assert!(pair[1].top() > pair[0].bottom() - 1.0, "stacked: {rows:?}");
        }
        for row in &rows {
            assert!(
                row.top() >= label.bottom() - 1.0 && row.left() > label.left() + 20.0,
                "under the label and indented: {row:?} under {label:?}"
            );
        }
    }

    #[test]
    fn the_pattern_controls_fold_away_in_a_heat_map_view() {
        let (mut app, _dir) = compared_spheres("pattern-fold");
        app.look.surface_pattern = SurfacePattern::Stripes;
        let mut h = Harness::new();
        let shown = |h: &mut Harness, app: &mut CompareApp, view: ViewMode| {
            app.look.view = view;
            for _ in 0..3 {
                h.step(app, vec![]);
            }
            let out = h.step(app, vec![]);
            (
                painted(&out, "Pattern contrast").len(),
                painted(&out, "Surface pattern: Stripes").len(),
            )
        };
        assert_eq!(
            shown(&mut h, &mut app, ViewMode::Overlay),
            (1, 0),
            "where the pattern shows, so do its controls"
        );
        for view in [ViewMode::Distance, ViewMode::Thickness] {
            assert_eq!(
                shown(&mut h, &mut app, view),
                (0, 1),
                "{view:?}: a heat map is never patterned, so they fold into one line"
            );
        }
        h.open_group(&mut app, "Surface pattern: Stripes");
        let out = h.step(&mut app, vec![]);
        assert_eq!(painted(&out, "Pattern contrast").len(), 1, "and open again");
    }

    #[test]
    fn every_menu_has_its_name_on_its_left() {
        let (mut app, _dir) = compared_spheres("menu-names");
        app.look.surface_pattern = SurfacePattern::Stripes;
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        h.open_group(&mut app, "Colours");
        let out = h.step(&mut app, vec![]);
        for (name, selected) in [
            ("Surface pattern", app.look.surface_pattern.label()),
            ("Stripe axis", app.look.stripe_axis.label()),
            ("Diverging scale", app.look.diverging.label()),
            ("Sequential scale", app.look.sequential.label()),
            ("PNG size", app.look.export_size.label()),
        ] {
            let label = leftmost(&out, name);
            let menu = painted(&out, selected)
                .into_iter()
                .find(|r| (r.center().y - label.center().y).abs() < 6.0)
                .unwrap_or_else(|| panic!("{name}'s menu shows {selected:?} on its row"));
            assert!(
                menu.left() > label.right(),
                "{name} is left of its menu: {label:?} then {menu:?}"
            );
        }
    }

    #[test]
    fn the_method_window_explains_the_nested_view() {
        let paragraphs = method_paragraphs(&SurfaceNames::default());
        let titles: Vec<&str> = paragraphs.iter().map(|(title, _)| *title).collect();
        assert_eq!(
            titles,
            [
                "Preparing",
                "Aligning",
                "Distance",
                "Volume",
                "Thickness",
                "Nested",
                "Scale bar"
            ]
        );
        let nested = &paragraphs[5].1;
        for word in ["overlap", "outer surface", "Lines", "Crosses", "voxel size"] {
            assert!(nested.contains(word), "{word:?} in {nested:?}");
        }
    }

    #[test]
    fn the_movies_turn_is_chosen_under_export_and_kept() {
        let (mut app, _dir) = compared_spheres("movie-turn");
        assert_eq!(app.movie_turn, export::MovieTurn::Steady);
        let mut h = Harness::new();
        h.step(&mut app, vec![]);
        let out = h.step(&mut app, vec![]);
        let label = leftmost(&out, "Movie turn");
        let slow = painted(&out, "12 s")
            .into_iter()
            .find(|r| (r.center().y - label.center().y).abs() < 6.0)
            .expect("its choices are on its row");
        h.click(&mut app, slow.center());
        assert_eq!(app.movie_turn, export::MovieTurn::Slow);
        assert_eq!(app.settings().movie_turn, export::MovieTurn::Slow);
        assert_eq!(app.export_state(None).movie_turn, export::MovieTurn::Slow);
    }

    #[test]
    fn a_movie_is_drawn_a_frame_after_it_is_asked_for_so_the_window_says_so_first() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, dir) = compared_spheres("movie-due");
        app.movie_turn = export::MovieTurn::Quick;
        app.dialogs = FileDialogs::Answer(Some(dir.join("turn.mp4")));
        let mut h = Harness::sized(egui::vec2(1280.0, 720.0));
        h.frame.wgpu_render_state = Some(rs);
        for _ in 0..3 {
            h.step(&mut app, vec![]);
        }
        let keys = SHORTCUTS
            .iter()
            .find(|(_, command)| *command == Command::SaveMovie)
            .map(|(shortcut, _)| *shortcut)
            .unwrap();
        let out = h.step(
            &mut app,
            vec![egui::Event::Key {
                key: keys.logical_key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: keys.modifiers,
            }],
        );
        assert!(app.movie_due.is_some(), "asked for");
        drop(out);
        let out = h.step(&mut app, vec![]);
        assert!(app.movie_due.is_some());
        assert!(!app.exports.is_busy(ExportKind::Movie), "not drawn yet");
        assert_eq!(painted(&out, "Drawing the movie").len(), 1);
        let out = h.step(&mut app, vec![]);
        assert!(app.movie_due.is_none());
        assert!(app.exports.is_busy(ExportKind::Movie) || app.exports.status.is_some());
        if app.exports.is_busy(ExportKind::Movie) {
            assert_eq!(
                painted(&out, "Saving movie").len(),
                1,
                "it names what it saves"
            );
        }
        pump_until(&mut app, Duration::from_secs(60), |a| !a.exports.any_busy());
        let status = &app.exports.status;
        assert!(matches!(status, Some(Outcome::Saved { .. })), "{status:?}");
    }

    #[test]
    fn a_movie_asked_by_key_or_button_gets_a_frame_for_its_line_one_to_show_it_then_is_drawn() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let keys = SHORTCUTS
            .iter()
            .find(|(_, command)| *command == Command::SaveMovie)
            .map(|(shortcut, _)| *shortcut)
            .unwrap();
        for by_button in [false, true] {
            let (mut app, dir) = compared_spheres("movie-notice");
            app.movie_turn = export::MovieTurn::Quick;
            app.dialogs = FileDialogs::Answer(Some(dir.join("turn.mp4")));
            let mut h = Harness::sized(egui::vec2(1280.0, 720.0));
            h.frame.wgpu_render_state = Some(rs.clone());
            for _ in 0..3 {
                h.step(&mut app, vec![]);
            }
            let asked = if by_button {
                let out = h.step(&mut app, vec![]);
                let at = leftmost(&out, "Save movie…").center();
                let button = |pressed| egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                h.step(&mut app, vec![egui::Event::PointerMoved(at), button(true)]);
                h.step(&mut app, vec![button(false)])
            } else {
                h.step(
                    &mut app,
                    vec![egui::Event::Key {
                        key: keys.logical_key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: keys.modifiers,
                    }],
                )
            };
            let how = if by_button { "button" } else { "key" };
            let announced = |out: &egui::FullOutput| painted(out, "Drawing the movie").len();
            let busy = |app: &CompareApp| app.exports.is_busy(ExportKind::Movie);
            assert_eq!(
                (announced(&asked), busy(&app)),
                (0, false),
                "{how}: the line gets its room in the frame it is asked for"
            );
            let next = h.step(&mut app, vec![]);
            assert_eq!(
                (announced(&next), busy(&app)),
                (1, false),
                "{how}: and is seen in the next, still not drawn"
            );
            let drawn = h.step(&mut app, vec![]);
            assert_eq!(announced(&drawn), 0, "{how}: drawn in the third");
            assert!(busy(&app) || app.exports.status.is_some(), "{how}");
            pump_until(&mut app, Duration::from_secs(60), |a| !a.exports.any_busy());
            let status = &app.exports.status;
            assert!(
                matches!(status, Some(Outcome::Saved { .. })),
                "{how}: {status:?}"
            );
        }
    }

    #[test]
    fn a_movie_turns_the_view_once_and_saves_as_an_mp4() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, dir) = nested_pair("movie", Vec3::new(3.0, 0.0, 0.0), WT_RADIUS);
        app.view_px = [64, 48];
        app.look.export_gizmo = true;
        let state = app.synced_export_state(Some(&rs));
        assert_eq!(app.exports.readiness(ExportKind::Movie, &state), Ok(()));

        let path = dir.join("turn.mp4");
        let ctx = egui::Context::default();
        app.dialogs = FileDialogs::Answer(Some(path.clone()));
        app.save(ExportKind::Movie, &ctx, Some(&rs));
        assert_eq!(
            app.readiness(ExportKind::Movie, Some(&rs)),
            Err(Refusal::Busy)
        );
        pump_until(&mut app, Duration::from_secs(60), |a| !a.exports.any_busy());
        let status = &app.exports.status;
        assert!(matches!(status, Some(Outcome::Saved { .. })), "{status:?}");

        let movie = export::read_mp4(&std::fs::read(&path).unwrap());
        assert_eq!(movie.pictures.len(), app.movie_turn.frames() as usize);
        let (size, _) = export::movie_size(state.png().unwrap());
        assert_eq!(movie.size, size);
        assert!(size.iter().all(|v| v % 2 == 0), "even sides: {size:?}");
        assert_eq!(movie.seconds, f64::from(app.movie_turn.seconds()));
        assert!(
            movie.pictures[0] != movie.pictures[15],
            "the axes turn with the view"
        );
    }

    #[test]
    fn a_movie_frame_turns_the_camera_markers_and_axes_together() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, _dir) = compared_spheres("movie-frames");
        app.view_px = [64, 48];
        app.look.export_gizmo = true;
        app.look.export_markers = true;
        app.look.view = ViewMode::Distance;
        let c = app.chain.results().comparisons.cloned().unwrap();
        app.current_spots(&c);
        let movie = app.synced_export_state(Some(&rs)).movie().expect("a movie");
        let first = movie.frame(0);
        assert_eq!(
            (
                first.camera.yaw,
                first.camera.pitch,
                first.camera.fov_short_side
            ),
            (app.camera.yaw, app.camera.pitch, app.camera.fov_short_side),
            "it starts from the view's side"
        );
        let frames = movie.turn.frames();
        let steps: Vec<f32> = (0..frames)
            .map(|i| (movie.frame(i).camera.yaw - first.camera.yaw) / std::f32::consts::TAU)
            .collect();
        assert!(
            steps
                .iter()
                .enumerate()
                .all(|(i, t)| (t - i as f32 / frames as f32).abs() < 1e-5),
            "evenly round, the last frame short of the first: {steps:?}"
        );
        let quarter = movie.frame(frames / 4);
        assert_eq!(quarter.camera.pitch, first.camera.pitch);
        assert_eq!(
            quarter.camera.target, first.camera.target,
            "about one centre"
        );
        assert_eq!(quarter.camera.distance, first.camera.distance);
        assert!(
            quarter.annotations.orientation != first.annotations.orientation,
            "the axes follow the camera"
        );
        assert!(
            !first.annotations.markers.is_empty(),
            "the Distance view's markers"
        );
        assert!(
            quarter.annotations.markers != first.annotations.markers,
            "the markers follow the surface"
        );
        assert_eq!(quarter.annotations.caption, first.annotations.caption);
    }

    #[test]
    fn a_movie_is_no_larger_than_its_limit_and_keeps_the_pngs_shape() {
        for png in [
            [3000, 2000],
            [2000, 3000],
            [800, 600],
            [256, 256],
            [16_384, 256],
        ] {
            let ([w, h], shrink) = export::movie_size(png);
            assert!(w.max(h) <= export::MOVIE_MAX_SIDE, "{png:?}: {w} × {h}");
            assert!(shrink <= 1.0 && w >= 1 && h >= 1, "{png:?}");
            let (before, after) = (png[0] as f32 / png[1] as f32, w as f32 / h as f32);
            assert!(
                png[1] < 512 || (before - after).abs() / before < 0.01,
                "{png:?} became {w} × {h}"
            );
        }
        assert_eq!(export::movie_size([800, 600]), ([800, 600], 1.0));
    }

    #[test]
    fn a_movie_frame_looks_like_the_png_made_smaller() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, _dir) = nested_pair("movie-look", Vec3::new(3.0, 0.0, 0.0), WT_RADIUS);
        pump_until(&mut app, Duration::from_secs(60), crosses_ready);
        app.view_px = [64, 48];
        app.look.checkerboard = true;
        let state = app.synced_export_state(Some(&rs));
        let run = state.run.as_ref().unwrap();
        assert!(
            run.view.strands.show_strands
                && matches!(run.view.background, Background::Checker { .. }),
            "strands and checker squares, which are drawn in pixels"
        );
        let scene = app.scene.renderer_mut().unwrap();
        let compose = |plan: export::FigurePlan, scene: &mut render::SceneRenderer| match plan
            .render(&rs, scene)
            .unwrap()
        {
            export::Picture::View(view) => view.compose(),
            export::Picture::Figure(_) => unreachable!(),
        };
        let movie = state.movie().unwrap().frame(0);
        let size = movie.view.size_px;
        assert!(movie.shrink < 0.6, "a PNG much larger than the movie");
        let png_plan = export::FigurePlan {
            camera: movie.camera,
            ..state.plan(ExportKind::Png).unwrap()
        };
        let png = compose(png_plan, scene);
        let small = image::imageops::resize(
            &png,
            size[0],
            size[1],
            image::imageops::FilterType::Triangle,
        );
        let unshrunk = export::FigurePlan {
            shrink: 1.0,
            ..movie.clone()
        };
        let distance = |a: &image::RgbaImage, b: &image::RgbaImage| {
            let total: u64 = a
                .as_raw()
                .iter()
                .zip(b.as_raw())
                .map(|(x, y)| u64::from(x.abs_diff(*y)))
                .sum();
            total as f64 / a.as_raw().len() as f64
        };
        let shrunk = distance(&small, &compose(movie, scene));
        let not_shrunk = distance(&small, &compose(unshrunk, scene));
        eprintln!("mean difference: shrunk {shrunk:.3}, unshrunk {not_shrunk:.3}");
        assert!(
            shrunk * 2.0 < not_shrunk,
            "lines and squares shrink with the picture: {shrunk} against {not_shrunk}"
        );
    }

    #[test]
    fn a_movie_keeps_the_surfaces_in_view_all_the_way_round_from_a_panned_and_zoomed_view() {
        let Some(rs) = render::headless_render_state() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let (mut app, _dir) = compared_spheres("movie-in-view");
        app.view_px = [64, 48];
        app.reset_view();
        app.camera.pan(400.0, -250.0, 300.0);
        app.camera.zoom(3.0);
        app.camera.pitch = 0.4;
        let (lo, hi) = app.scene_bounds().unwrap();
        let state = app.synced_export_state(Some(&rs));
        let movie = state.movie().unwrap();
        let [w, h] = movie.frame(0).view.size_px.map(|v| v as f32);
        let corners: Vec<Vec3> = (0..8)
            .map(|i| {
                Vec3::new(
                    if i & 1 == 0 { lo.x } else { hi.x },
                    if i & 2 == 0 { lo.y } else { hi.y },
                    if i & 4 == 0 { lo.z } else { hi.z },
                )
            })
            .collect();
        let centre = (lo + hi) * 0.5;
        for i in 0..movie.turn.frames() {
            let camera = movie.frame(i).camera;
            assert!(
                (camera.target - centre).length() < 1e-3,
                "frame {i} aims at the middle"
            );
            let view_proj = camera.proj(w / h) * camera.view();
            for corner in &corners {
                let clip = view_proj * corner.extend(1.0);
                let ndc = clip.truncate() / clip.w;
                assert!(
                    clip.w > 0.0 && ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0,
                    "frame {i}: {corner:?} at {ndc:?}"
                );
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    struct DemoState {
        look: Look,
        marked_spot: Option<usize>,
        fit: FitKind,
        show_frame: bool,
        show_numbers: bool,
        show_controls: bool,
        show_manual: bool,
        camera: OrbitCamera,
    }

    fn demo_state(app: &CompareApp) -> DemoState {
        DemoState {
            look: app.look,
            marked_spot: app.marked_spot,
            fit: app.chain.active(),
            show_frame: app.show_frame,
            show_numbers: app.show_numbers,
            show_controls: app.show_controls,
            show_manual: app.show_manual,
            camera: app.camera,
        }
    }

    fn app_ready_for_the_demo(window: egui::Vec2) -> (CompareApp, Harness, TempDir) {
        let (mut app, dir) = compared_spheres("demo");
        app.example_dir = app
            .open_paths()
            .and_then(|paths| paths[0].parent().map(PathBuf::from));
        let mut h = Harness::sized(window);
        h.step(&mut app, vec![]);
        (app, h, dir)
    }

    fn demo_frame_on(app: &mut CompareApp, h: &mut Harness) {
        if app.results_stale() {
            std::thread::sleep(Duration::from_millis(2));
        }
        h.time += 0.05 - 1.0 / 60.0;
        h.step(app, vec![]);
    }

    fn the_demo_plays_each_step_and_puts_back_what_it_changed_at(window: egui::Vec2) {
        let (mut app, mut h, _dir) = app_ready_for_the_demo(window);
        app.camera.orbit(25.0, -12.0);
        app.show_frame = true;
        app.show_manual = true;
        app.look.smooth_surfaces = true;
        app.look.distance.other_opacity = 0.6;
        app.chain.select_fit(FitKind::Scaled);
        app.look.distance.show = Role::Ko;
        app.look.overlay.show_ko = false;
        app.look.export_size = ExportSize::MatchView;
        pump_until(&mut app, Duration::from_secs(60), settled);
        let before = demo_state(&app);
        let settings = app.settings();
        let started = h.time;
        app.start_demo(&h.ctx);
        assert!(app.demo.running());
        let mut last = 0;
        let mut seen = Vec::new();
        let mut camera_at_start = app.camera;
        let mut step_began = h.time;
        let mut toggles = 0;
        for frame in 0..8000 {
            demo_frame_on(&mut app, &mut h);
            if let Some(at) = app.demo.pointer() {
                assert!(
                    egui::Rect::from_min_size(egui::Pos2::ZERO, window).contains(at),
                    "frame {frame}: the pointer is at {at:?}, outside the window"
                );
            }
            let now = app.demo.step().unwrap_or(0);
            if now != last {
                if last > 0 {
                    let step = demo::SCRIPT[last - 1];
                    if step.act == demo::Do::Key(Command::ToggleControls) {
                        toggles += 1;
                    }
                    assert_demo_step_done(&app, &h, step, camera_at_start, toggles, last);
                    let moving = match step.act {
                        demo::Do::Turn => demo::TURN_SECONDS,
                        demo::Do::Zoom => demo::ZOOM_SECONDS,
                        demo::Do::Slide(..) => demo::SLIDE_SECONDS,
                        _ => 0.0,
                    };
                    let took = h.time - step_began;
                    let slack = demo::PATIENCE_SECONDS / 5.0;
                    assert!(
                        took < step.hold_seconds + moving + slack,
                        "step {last} took {took:.1} s: {:?}",
                        step.act
                    );
                    assert_eq!(app.settings(), settings, "step {last}: the settings stay");
                    seen.push(last);
                }
                camera_at_start = app.camera;
                step_began = h.time;
                last = now;
            }
            if !app.demo.running() {
                break;
            }
        }
        assert!(!app.demo.running(), "the tour ends");
        assert!(
            h.time - started < 100.0,
            "the tour took {:.0} s, longer than its minute and a half",
            h.time - started
        );
        assert_eq!(
            seen,
            (1..=demo::SCRIPT.len()).collect::<Vec<_>>(),
            "every step plays, in order"
        );
        assert_eq!(
            demo_state(&app),
            before,
            "what the tour changed is put back"
        );
        assert!(
            !egui::Popup::is_any_open(&h.ctx),
            "the menu the tour opened is closed"
        );
    }

    fn assert_demo_step_done(
        app: &CompareApp,
        h: &Harness,
        step: demo::Step,
        camera_at_start: OrbitCamera,
        toggles: usize,
        n: usize,
    ) {
        use demo::{Do, Target};
        match step.act {
            Do::Press(Target::Command(Command::Show(mode))) => {
                assert_eq!(app.look.view, mode, "step {n}");
            }
            Do::Press(Target::Command(Command::Fit(kind))) => {
                assert_eq!(app.chain.active(), kind, "step {n}");
            }
            Do::Press(Target::Command(Command::ToggleFrame)) => {
                assert!(app.show_frame, "step {n}");
            }
            Do::Press(Target::Smooth) => assert!(app.look.smooth_surfaces, "step {n}"),
            Do::Press(Target::NestedStyle(mode)) => {
                assert_eq!(app.look.nested.mode, mode, "step {n}");
            }
            Do::Press(Target::ThicknessDifference) => {
                assert_eq!(
                    app.look.thickness.mode,
                    ThicknessMode::Difference,
                    "step {n}"
                );
            }
            Do::Press(Target::Largest(i)) => {
                assert_eq!(app.marked_spot, Some(i), "step {n}");
                assert_ne!(
                    app.camera, camera_at_start,
                    "step {n}: the view turns to it"
                );
            }
            Do::Press(Target::CameraMenu) => {
                assert!(egui::Popup::is_any_open(&h.ctx), "step {n}: the menu opens");
            }
            Do::Press(Target::ViewFrom(axis)) => {
                let mut along = app.camera;
                along.preset(axis);
                assert_eq!(app.camera, along, "step {n}");
                assert!(
                    !egui::Popup::is_any_open(&h.ctx),
                    "step {n}: the menu closes"
                );
            }
            Do::Key(Command::ResetView) => {
                let home = OrbitCamera::default();
                assert_eq!(
                    (app.camera.yaw, app.camera.pitch),
                    (home.yaw, home.pitch),
                    "step {n}: the camera is turned back"
                );
                assert_eq!(
                    app.framed_for.map(|(camera, _)| camera),
                    Some(app.camera),
                    "step {n}: and frames the surfaces"
                );
            }
            Do::Key(Command::ToggleControls) => {
                assert_eq!(app.show_controls, toggles.is_multiple_of(2), "step {n}");
            }
            Do::Slide(Target::OtherOpacity, to) => {
                assert_eq!(app.look.distance.other_opacity, to, "step {n}");
            }
            Do::Turn | Do::Zoom => {
                assert_eq!(app.camera, camera_at_start, "step {n}: the view comes back");
            }
            Do::Point(_) => {}
            act => panic!("step {n}: nothing checks {act:?}"),
        }
    }

    #[test]
    fn space_pauses_the_demo_and_the_right_arrow_skips_a_step() {
        let (mut app, mut h, _dir) = app_ready_for_the_demo(HARNESS_WINDOW);
        app.start_demo(&h.ctx);
        for _ in 0..4000 {
            demo_frame_on(&mut app, &mut h);
            if app.demo.step().is_some_and(|n| n >= 2) {
                break;
            }
        }
        let step = app.demo.step().expect("it plays");
        h.press(&mut app, NO_KEYS, egui::Key::Space);
        assert!(app.demo.running() && app.demo.paused(), "Space pauses it");
        let (camera, pointer) = (app.camera, app.demo.pointer());
        for _ in 0..200 {
            demo_frame_on(&mut app, &mut h);
        }
        assert_eq!(app.demo.step(), Some(step), "paused, it stays on its step");
        assert_eq!((app.camera, app.demo.pointer()), (camera, pointer));
        h.press(&mut app, NO_KEYS, egui::Key::Space);
        assert!(app.demo.running() && !app.demo.paused(), "Space plays on");
        let distance = demo::SCRIPT
            .iter()
            .position(|s| s.act == demo::Do::Press(Command::Show(ViewMode::Distance).into()))
            .unwrap();
        while app.demo.step().is_some_and(|n| n <= distance + 1) {
            let at = app.demo.step();
            h.press(&mut app, NO_KEYS, egui::Key::ArrowRight);
            assert!(app.demo.running(), "the right arrow does not stop it");
            assert_eq!(app.demo.step(), at.map(|n| n + 1), "it skips one step");
        }
        assert_eq!(
            app.look.view,
            ViewMode::Distance,
            "what was skipped was done"
        );
        assert!(app.look.smooth_surfaces);
        assert!(!egui::Popup::is_any_open(&h.ctx), "the camera menu closed");
    }

    #[test]
    fn the_demo_plays_each_step_and_puts_back_what_it_changed() {
        the_demo_plays_each_step_and_puts_back_what_it_changed_at(HARNESS_WINDOW);
    }

    #[test]
    fn the_demo_plays_in_the_smallest_window_too() {
        the_demo_plays_each_step_and_puts_back_what_it_changed_at(egui::Vec2::from(
            MIN_WINDOW_SIZE,
        ));
    }

    #[test]
    fn a_key_or_a_click_stops_the_demo_and_puts_things_back() {
        for stop in ["key", "click", "scroll"] {
            let (mut app, mut h, _dir) = app_ready_for_the_demo(egui::Vec2::from(MIN_WINDOW_SIZE));
            let before = demo_state(&app);
            app.start_demo(&h.ctx);
            for _ in 0..4000 {
                demo_frame_on(&mut app, &mut h);
                if app.demo.step().is_some_and(|n| n >= 9) {
                    break;
                }
            }
            assert!(app.demo.step().is_some_and(|n| n >= 9), "{stop}: it plays");
            assert_ne!(demo_state(&app), before, "{stop}: it has changed something");
            match stop {
                "key" => h.press(&mut app, NO_KEYS, egui::Key::Escape),
                "click" => h.click(&mut app, egui::pos2(5.0, 5.0)),
                _ => {
                    h.step(
                        &mut app,
                        vec![egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Line,
                            delta: egui::vec2(0.0, -1.0),
                            phase: egui::TouchPhase::Move,
                            modifiers: egui::Modifiers::NONE,
                        }],
                    );
                }
            }
            h.step(&mut app, vec![]);
            assert!(!app.demo.running(), "{stop}: it stops");
            assert_eq!(demo_state(&app), before, "{stop}: and puts things back");
        }
    }

    #[test]
    fn files_dropped_during_the_tour_leave_the_controls_where_the_user_scrolls_them() {
        let window = egui::Vec2::from(MIN_WINDOW_SIZE);
        let (mut app, mut h, dir) = app_ready_for_the_demo(window);
        let smooth = demo::SCRIPT
            .iter()
            .position(|step| step.act == demo::Do::Press(demo::Target::Smooth))
            .expect("the tour presses Smooth surfaces");
        app.start_demo(&h.ctx);
        for _ in 0..4000 {
            demo_frame_on(&mut app, &mut h);
            if app.demo.step() == Some(smooth + 1) {
                break;
            }
        }
        assert_eq!(
            app.demo.step(),
            Some(smooth + 1),
            "the tour heads for Smooth surfaces"
        );
        let own = [
            write_sphere(&dir, "own_a.stl", Vec3::ZERO, 19.0),
            write_sphere(&dir, "own_b.stl", Vec3::X, 21.0),
        ];
        h.drop_files(&mut app, &[&own[0], &own[1]]);
        assert!(!app.demo.running(), "a drop ends the tour");
        pump_until(&mut app, Duration::from_secs(60), compared_and_settled);

        let over_controls = egui::pos2(150.0, window.y / 2.0);
        h.step(&mut app, vec![egui::Event::PointerMoved(over_controls)]);
        let to_the_end = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Page,
            delta: egui::vec2(0.0, -50.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        };
        h.step(&mut app, vec![to_the_end]);
        let mut out = h.step(&mut app, vec![]);
        let scrolled_to = leftmost(&out, "Setups");
        for _ in 0..120 {
            out = h.step(&mut app, vec![]);
        }
        assert_eq!(
            painted(&out, "Setups"),
            vec![scrolled_to],
            "the controls stay at their end, where the wheel left them"
        );
    }

    #[test]
    fn the_tour_ring_reads_on_the_white_controls() {
        fn rings(shape: &egui::Shape, around: egui::Rect, found: &mut Vec<egui::Color32>) {
            match shape {
                egui::Shape::Rect(r)
                    if r.fill == egui::Color32::TRANSPARENT
                        && r.stroke.width >= 2.0
                        && r.rect.contains_rect(around) =>
                {
                    found.push(r.stroke.color);
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| rings(s, around, found)),
                _ => {}
            }
        }
        let (mut app, mut h, _dir) = app_ready_for_the_demo(egui::Vec2::from(MIN_WINDOW_SIZE));
        let smooth = demo::SCRIPT
            .iter()
            .position(|step| step.act == demo::Do::Press(demo::Target::Smooth))
            .expect("the tour presses Smooth surfaces");
        app.start_demo(&h.ctx);
        let mut best = None;
        for _ in 0..4000 {
            if app.results_stale() {
                std::thread::sleep(Duration::from_millis(2));
            }
            h.time += 0.05 - 1.0 / 60.0;
            let out = h.step(&mut app, vec![]);
            if app.demo.step() != Some(smooth + 1) {
                continue;
            }
            let Some(&label) = painted(&out, "Smooth surfaces").first() else {
                continue;
            };
            let mut colours = Vec::new();
            for clipped in &out.shapes {
                rings(&clipped.shape, label, &mut colours);
            }
            if let Some(ratio) = colours
                .iter()
                .map(|&c| theme::contrast(c, theme::PANEL))
                .max_by(f64::total_cmp)
            {
                best = Some(ratio);
                break;
            }
        }
        let ratio = best.expect("the tour rings Smooth surfaces");
        assert!(ratio >= 3.0, "the ring is {ratio:.2}:1 on the controls");
    }

    #[test]
    fn the_click_that_starts_the_demo_does_not_stop_it() {
        let (mut app, mut h, _dir) = app_ready_for_the_demo(HARNESS_WINDOW);
        let out = h.step(&mut app, vec![]);
        let help = painted(&out, "Help");
        assert_eq!(help.len(), 1, "{help:?}");
        h.click(&mut app, help[0].center());
        let out = h.step(&mut app, vec![]);
        let item = painted(&out, "Watch a demo…");
        assert_eq!(item.len(), 1, "Help lists the demo: {item:?}");
        h.click(&mut app, item[0].center());
        for _ in 0..30 {
            h.step(&mut app, vec![]);
        }
        assert!(app.demo.running(), "it keeps playing after the click");
    }

    fn app_with_a_pair_of_its_own() -> (CompareApp, Harness, TempDir) {
        let (mut app, dir) = compared_spheres("demo-own-pair");
        app.example_dir = Some(dir.join("example"));
        app.names = SurfaceNames::new("Control", "Mutant");
        app.set_nudge(
            FitKind::Rigid,
            Nudge {
                rot_deg: [0.0, 4.0, 0.0],
                shift: [0.5, 0.0, 0.0],
            },
        );
        app.set_voxel(1.25);
        app.chain.set_debounce(Duration::ZERO);
        pump_until(&mut app, Duration::from_secs(60), |a| {
            compared_and_settled(a) && !a.chain.recompare_pending() && !a.results_stale()
        });
        app.look.view = ViewMode::Distance;
        app.camera.orbit(25.0, -12.0);
        let mut h = Harness::sized(HARNESS_WINDOW);
        h.step(&mut app, vec![]);
        (app, h, dir)
    }

    #[derive(Debug, PartialEq)]
    struct OwnPairState {
        paths: Option<[PathBuf; 2]>,
        names: SurfaceNames,
        nudges: [Nudge; 3],
        voxel: AutoOr<f32>,
        recent: Vec<RecentPair>,
        settings: Settings,
        comparisons: Option<*const Comparisons>,
    }

    fn own_pair_state(app: &CompareApp) -> OwnPairState {
        OwnPairState {
            paths: app.open_paths(),
            names: app.names.clone(),
            nudges: FitKind::ALL.map(|k| app.chain.nudge(k)),
            voxel: app.chain.voxel_setting(),
            recent: app.recent.clone(),
            settings: app.settings(),
            comparisons: app.chain.results().comparisons.map(Arc::as_ptr),
        }
    }

    #[test]
    fn the_demo_sets_a_pair_of_the_users_aside_and_brings_it_back_as_it_was() {
        for end in ["Escape", "its last step", "a file opened"] {
            let (mut app, mut h, dir) = app_with_a_pair_of_its_own();
            let before = (demo_state(&app), own_pair_state(&app));
            assert!(before.1.comparisons.is_some(), "the pair is compared");
            app.start_demo(&h.ctx);
            assert!(app.demo.running(), "{end}: it starts without a question");
            assert!(
                app.open_paths() != before.1.paths,
                "{end}: the example opens"
            );
            assert_eq!(
                app.settings(),
                before.1.settings,
                "{end}: the settings file keeps the user's names and pairs"
            );
            for _ in 0..4000 {
                if app.demo.step().is_some_and(|s| s >= 3) {
                    break;
                }
                assert!(app.demo.running(), "{end}: the example opens and it plays");
                h.step(&mut app, vec![]);
            }
            assert_eq!(app.names, SurfaceNames::new("WT", "KO"));
            assert_eq!(
                app.settings(),
                before.1.settings,
                "{end}: and still does once the example is open"
            );
            match end {
                "Escape" => h.press(&mut app, NO_KEYS, egui::Key::Escape),
                "a file opened" => {
                    let other = write_sphere(&dir, "c.stl", Vec3::ZERO, 21.0);
                    app.open(Role::Ko, other);
                    assert!(!app.demo.running(), "{end}: the tour gives way");
                    assert_eq!(
                        app.chain.object(Role::Wt).map(|p| p.path.clone()),
                        before.1.paths.as_ref().map(|p| p[0].clone()),
                        "{end}: the file opens beside the user's own Surface 1"
                    );
                    assert_eq!(app.names, before.1.names);
                    continue;
                }
                _ => {
                    for _ in 0..(3 * demo::SCRIPT.len()) {
                        if !app.demo.running() {
                            break;
                        }
                        h.press(&mut app, NO_KEYS, egui::Key::ArrowRight);
                    }
                }
            }
            h.step(&mut app, vec![]);
            assert!(!app.demo.running(), "{end}: it ends");
            assert_eq!(
                (demo_state(&app), own_pair_state(&app)),
                before,
                "{end}: the pair is back with its names, nudges, voxel size and results"
            );
            assert!(!app.results_stale(), "{end}: nothing is worked out again");
            let out = h.step(&mut app, vec![]);
            let texts = painted_texts(&out);
            assert!(
                texts.iter().any(|(t, _)| t.contains("Control"))
                    && !texts.iter().any(|(t, _)| t.contains("WT")),
                "{end}: the window names the user's surfaces again"
            );
            assert_eq!(app.settings(), before.1.settings);
        }
    }

    #[test]
    fn try_the_example_asks_before_it_takes_the_place_of_open_surfaces() {
        let (mut app, mut h, _dir) = app_with_a_pair_of_its_own();
        let before = own_pair_state(&app);
        app.try_example();
        for _ in 0..3 {
            h.step(&mut app, vec![]);
        }
        let out = h.step(&mut app, vec![]);
        assert!(
            painted_texts(&out)
                .iter()
                .any(|(t, _)| t.contains("They are then called WT and KO")),
            "the question says what changes"
        );
        let cancel = painted(&out, "Cancel");
        assert_eq!(cancel.len(), 1, "the question has a Cancel: {cancel:?}");
        h.click(&mut app, cancel[0].center());
        h.step(&mut app, vec![]);
        assert_eq!(
            own_pair_state(&app),
            before,
            "Cancel leaves the pair as it was"
        );
        app.try_example();
        for _ in 0..3 {
            h.step(&mut app, vec![]);
        }
        let out = h.step(&mut app, vec![]);
        let open = painted(&out, "Open the example");
        assert_eq!(open.len(), 1, "{open:?}");
        h.click(&mut app, open[0].center());
        pump_until(&mut app, Duration::from_secs(120), compared_and_settled);
        assert!(app.example_is_open());
        assert_eq!(
            app.recent, before.recent,
            "the example is not a recent pair"
        );
    }

    #[test]
    fn the_left_arrow_and_the_back_button_play_the_step_before_again() {
        let (mut app, mut h, _dir) = app_ready_for_the_demo(HARNESS_WINDOW);
        app.start_demo(&h.ctx);
        let mut began = Vec::new();
        let mut play_to = |app: &mut CompareApp, h: &mut Harness, n: usize| {
            for _ in 0..8000 {
                if !app.demo.running() || app.demo.step().is_some_and(|s| s >= n) {
                    break;
                }
                let before = app.demo.step();
                demo_frame_on(app, h);
                if app.demo.step() != before {
                    began.truncate(app.demo.step().unwrap_or(1) - 1);
                    began.push(demo_state(app));
                }
            }
            began.clone()
        };
        let began = play_to(&mut app, &mut h, 7);
        assert!(matches!(
            demo::SCRIPT[5].act,
            demo::Do::Press(demo::Target::ViewFrom(_))
        ));
        h.press(&mut app, NO_KEYS, egui::Key::ArrowLeft);
        assert_eq!(app.demo.step(), Some(5), "the left arrow goes back");
        assert_eq!(demo_state(&app), began[4], "to what was set when it began");
        let began = play_to(&mut app, &mut h, 11);
        let out = h.step(&mut app, vec![]);
        let back = painted(&out, "Back");
        assert_eq!(back.len(), 1, "the caption has a Back button: {back:?}");
        h.click(&mut app, back[0].center());
        h.step(&mut app, vec![]);
        assert!(
            app.demo.running(),
            "a click on the caption does not stop the tour"
        );
        assert_eq!(app.demo.step(), Some(10));
        assert_eq!(demo_state(&app), began[9]);
        let out = h.step(&mut app, vec![]);
        h.click(&mut app, painted(&out, "Pause")[0].center());
        let out = h.step(&mut app, vec![]);
        assert!(app.demo.paused(), "the Pause button pauses");
        assert!(
            painted_texts(&out)
                .iter()
                .any(|(t, _)| t.starts_with("Paused at step")),
            "and the caption says so"
        );
        assert_eq!(painted(&out, "Play").len(), 1, "the button now plays on");
        h.click(&mut app, painted(&out, "Stop")[0].center());
        h.step(&mut app, vec![]);
        assert!(!app.demo.running(), "Stop ends the tour");
    }

    #[test]
    fn the_start_screen_offers_the_demo() {
        let mut app = stepped_app();
        let mut h = Harness::sized(HARNESS_WINDOW);
        let out = h.step(&mut app, vec![]);
        assert_eq!(painted(&out, "Watch a demo").len(), 1);
    }
}
