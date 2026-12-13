use super::dialogs::{FileDialogs, FileFilter};
use super::export::{self, ExportBackground};
use super::matrix::{self, Matrix};
use super::notation::{self, Measure};
use super::palette::write_atomically;
use crate::batch::{
    compare_pair, folder_voxel, oriented, pairs, prepare_animal, to_csv, CsvHeader, CsvRow, Group,
    PairNumbers, PairOutcome, Scan,
};
use crate::groups::{means, permanova, Distances, Means, NoTest, Test};
use crate::metrics::{iso8601_utc, Unit};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::SystemTime;

const FOOTER_ROOM: f32 = 64.0;
const MIN_TABLE_HEIGHT: f32 = 120.0;
const DEFAULT_GROUP_NAMES: [&str; 2] = ["Group 1", "Group 2"];

type Wake = Arc<dyn Fn() + Send + Sync>;
type Outcome = Result<PairNumbers, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Ordered {
    surface1: usize,
    surface2: usize,
}

impl Ordered {
    fn is_name_order(self) -> bool {
        self.surface1 < self.surface2
    }
}

#[derive(Default)]
struct Outcomes {
    name_order: HashMap<Ordered, Outcome>,
    turned: HashMap<Ordered, Outcome>,
}

impl Outcomes {
    fn get(&self, pair: Ordered) -> Option<&Outcome> {
        if pair.is_name_order() {
            self.name_order.get(&pair)
        } else {
            self.turned.get(&pair)
        }
    }

    fn entry(&mut self, pair: Ordered) -> Entry<'_, Ordered, Outcome> {
        if pair.is_name_order() {
            self.name_order.entry(pair)
        } else {
            self.turned.entry(pair)
        }
    }

    fn insert(&mut self, pair: Ordered, outcome: Outcome) {
        self.entry(pair).insert_entry(outcome);
    }

    fn is_empty(&self) -> bool {
        self.name_order.is_empty() && self.turned.is_empty()
    }
}

enum Message {
    Unreadable(usize, String),
    Voxel(f32),
    Pair(Ordered, Outcome),
}

struct Worker {
    jobs: Sender<Ordered>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Message>,
}

impl Worker {
    fn spawn(paths: Vec<PathBuf>, wake: Wake) -> Worker {
        let (jobs, job_rx) = channel::<Ordered>();
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancel);
        std::thread::spawn(move || {
            let mut prepared = Vec::with_capacity(paths.len());
            for (i, path) in paths.iter().enumerate() {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                match prepare_animal(path) {
                    Ok(p) => prepared.push(Some(p)),
                    Err(e) => {
                        prepared.push(None);
                        let _ = tx.send(Message::Unreadable(i, format!("{e:#}")));
                    }
                }
            }
            let voxel = folder_voxel(&prepared);
            if let Some(v) = voxel {
                let _ = tx.send(Message::Voxel(v));
            }
            wake();
            while let Ok(pair) = job_rx.recv() {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let outcome = match (&prepared[pair.surface1], &prepared[pair.surface2], voxel) {
                    (Some(a), Some(b), Some(v)) => {
                        compare_pair(a, b, v).map_err(|e| format!("{e:#}"))
                    }
                    _ => Err("an animal could not be read".to_string()),
                };
                if tx.send(Message::Pair(pair, outcome)).is_err() {
                    return;
                }
                wake();
            }
        });
        Worker { jobs, cancel, rx }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Order,
    Assd,
    Hd95,
    Dice,
    VolumeRatio,
}

impl Column {
    fn most_different_first(self, n: &PairNumbers) -> f64 {
        match self {
            Column::Order => 0.0,
            Column::Assd => -n.assd,
            Column::Hd95 => -n.hd95,
            Column::Dice => n.dice,
            Column::VolumeRatio => -(n.volume_ratio_s2_s1.ln().abs()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Distance {
    Assd,
    Hd95,
    OneMinusDice,
}

impl Distance {
    pub const ALL: [Distance; 3] = [Distance::Assd, Distance::Hd95, Distance::OneMinusDice];

    pub fn label(self) -> &'static str {
        match self {
            Distance::Assd => "ASSD",
            Distance::Hd95 => "Hausdorff 95 %",
            Distance::OneMinusDice => "1 − Dice",
        }
    }

    fn csv_name(self) -> &'static str {
        match self {
            Distance::Assd => "assd",
            Distance::Hd95 => "hausdorff_95",
            Distance::OneMinusDice => "1 - dice",
        }
    }

    fn of(self, n: &PairNumbers) -> f64 {
        match self {
            Distance::Assd => n.assd,
            Distance::Hd95 => n.hd95,
            Distance::OneMinusDice => 1.0 - n.dice,
        }
    }

    fn unit(self) -> Unit {
        match self {
            Distance::OneMinusDice => Unit::Ratio,
            _ => Unit::Length,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Table,
    Matrix,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupReport {
    pub distance: Distance,
    pub means: Means,
    pub test: Test,
}

type ReportKey = (Vec<Option<Group>>, Distance, usize);

pub struct Row<'a> {
    pub first: usize,
    pub second: usize,
    pub outcome: Option<&'a Outcome>,
}

pub struct FolderRun {
    pub dir: PathBuf,
    pub scan: Scan,
    pub groups: Vec<Option<Group>>,
    pub typed_group_names: [String; 2],
    results: Outcomes,
    requested: HashSet<Ordered>,
    pub unreadable: Vec<(usize, String)>,
    pub voxel: Option<f32>,
    worker: Option<Worker>,
    stopped: bool,
    wake: Wake,
    sort: Column,
    pub test_distance: Distance,
    pub view: View,
    cached_report: Option<(ReportKey, Result<GroupReport, NoTest>)>,
    saving: Option<Receiver<Option<Result<PathBuf, String>>>>,
    pub saved: Option<Result<PathBuf, String>>,
}

impl FolderRun {
    pub fn start(dir: PathBuf, scan: Scan, wake: impl Fn() + Send + Sync + 'static) -> FolderRun {
        let n = scan.animals.len();
        let mut run = FolderRun {
            dir,
            scan,
            groups: vec![None; n],
            typed_group_names: [String::new(), String::new()],
            results: Outcomes::default(),
            requested: HashSet::new(),
            unreadable: Vec::new(),
            voxel: None,
            worker: None,
            stopped: false,
            wake: Arc::new(wake),
            sort: Column::Order,
            test_distance: Distance::Assd,
            view: View::Table,
            cached_report: None,
            saving: None,
            saved: None,
        };
        run.request_missing();
        run
    }

    fn needed(&self) -> Vec<Ordered> {
        let all = pairs(self.scan.animals.len());
        let turned = all
            .iter()
            .map(|&(i, j)| oriented(&self.groups, i, j))
            .filter(|&(a, b)| a > b);
        all.iter()
            .copied()
            .chain(turned)
            .map(|(surface1, surface2)| Ordered { surface1, surface2 })
            .collect()
    }

    fn request_missing(&mut self) {
        if self.stopped {
            return;
        }
        for pair in self.needed() {
            if self.requested.contains(&pair) {
                continue;
            }
            let worker = self.worker.get_or_insert_with(|| {
                let paths = self.scan.animals.iter().map(|a| a.path.clone()).collect();
                Worker::spawn(paths, Arc::clone(&self.wake))
            });
            if worker.jobs.send(pair).is_err() {
                self.results
                    .insert(pair, Err("the comparison stopped unexpectedly".into()));
            }
            self.requested.insert(pair);
        }
    }

    pub fn poll(&mut self) {
        if let Some(worker) = &self.worker {
            loop {
                match worker.rx.try_recv() {
                    Ok(Message::Unreadable(i, e)) => {
                        if !self.unreadable.iter().any(|(j, _)| *j == i) {
                            self.unreadable.push((i, e));
                        }
                    }
                    Ok(Message::Voxel(v)) => self.voxel = Some(v),
                    Ok(Message::Pair(pair, outcome)) => {
                        self.results.insert(pair, outcome);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        for pair in &self.requested {
                            self.results.entry(*pair).or_insert_with(|| {
                                Err("the comparison stopped unexpectedly".into())
                            });
                        }
                        break;
                    }
                }
            }
        }
        if let Some(rx) = &self.saving {
            match rx.try_recv() {
                Ok(outcome) => {
                    self.saving = None;
                    self.saved = outcome;
                }
                Err(TryRecvError::Disconnected) => self.saving = None,
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    pub fn pending(&self) -> usize {
        self.requested
            .iter()
            .filter(|p| self.results.get(**p).is_none())
            .count()
    }

    pub fn running(&self) -> bool {
        !self.stopped && self.pending() > 0
    }

    pub fn stop(&mut self) {
        self.stopped = true;
        self.worker = None;
        let results = &self.results;
        self.requested.retain(|p| results.get(*p).is_some());
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    pub fn resume(&mut self) {
        self.stopped = false;
        self.request_missing();
    }

    pub fn set_group(&mut self, i: usize, group: Option<Group>) {
        if self.groups.get(i).is_some_and(|g| *g != group) {
            self.groups[i] = group;
            self.request_missing();
        }
    }

    pub fn group_name(&self, group: Group) -> &str {
        let typed = self.typed_group_names[group.index()].trim();
        if typed.is_empty() {
            DEFAULT_GROUP_NAMES[group.index()]
        } else {
            typed
        }
    }

    pub fn in_name_order(&self, i: usize, j: usize) -> Option<&Outcome> {
        self.results.name_order.get(&Ordered {
            surface1: i,
            surface2: j,
        })
    }

    pub fn distances(&self, distance: Distance) -> Distances {
        let mut d = Distances::new(self.scan.animals.len());
        for (i, j) in pairs(self.scan.animals.len()) {
            if let Some(Ok(n)) = self.in_name_order(i, j) {
                d.set(i, j, distance.of(n));
            }
        }
        d
    }

    pub fn report(&mut self) -> Result<GroupReport, NoTest> {
        let key = (
            self.groups.clone(),
            self.test_distance,
            self.results.name_order.len(),
        );
        if let Some((cached, report)) = &self.cached_report {
            if *cached == key {
                return *report;
            }
        }
        let d = self.distances(self.test_distance);
        let report = means(&d, &self.groups).and_then(|means| {
            Ok(GroupReport {
                distance: self.test_distance,
                means,
                test: permanova(&d, &self.groups)?,
            })
        });
        self.cached_report = Some((key, report));
        report
    }

    pub fn matrix(&self, units: &str) -> Matrix {
        let d = self.distances(self.test_distance);
        let order = matrix::order(&self.groups);
        let n = order.len();
        let mut values = vec![None; n * n];
        for (r, &a) in order.iter().enumerate() {
            for (c, &b) in order.iter().enumerate() {
                if a != b {
                    values[r * n + c] = Some(d.get(a, b)).filter(|v| v.is_finite());
                }
            }
        }
        let measure = Measure::new(self.test_distance.unit(), units);
        let mut m = Matrix {
            names: order
                .iter()
                .map(|&i| self.scan.animals[i].label.clone())
                .collect(),
            groups: order.iter().map(|&i| self.groups[i]).collect(),
            animals: order,
            values,
            title: match self.test_distance.unit() {
                Unit::Length => format!("{} ({units})", self.test_distance.label()),
                _ => self.test_distance.label().to_string(),
            },
            ends: [String::new(), String::new()],
            group_names: [Group::One, Group::Two].map(|g| self.group_name(g).to_string()),
        };
        if let Some((lo, hi)) = m.range() {
            m.ends = [lo, hi].map(|v| notation::quantity(Some(v), measure));
        }
        m
    }

    pub fn save_matrix(
        &mut self,
        dialogs: FileDialogs,
        units: &str,
        lut: [[u8; 4]; 256],
        colours: [[u8; 3]; 2],
        background: ExportBackground,
    ) {
        if self.saving.is_some() {
            return;
        }
        let m = self.matrix(units);
        let name = format!("phenomesh-matrix-{}", folder_name(&self.dir));
        self.write_off_thread(
            dialogs,
            "Save the matrix as PNG",
            FileFilter {
                name: "PNG",
                extension: "png",
            },
            name,
            move || {
                let img = export::matrix::render(&m, &lut, colours, background)
                    .map_err(|e| format!("{e:#}"))?;
                let mut bytes = Vec::new();
                img.write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )
                .map_err(|e| e.to_string())?;
                Ok(bytes)
            },
        );
    }

    fn write_off_thread(
        &mut self,
        dialogs: FileDialogs,
        title: &'static str,
        filter: FileFilter,
        name: String,
        bytes: impl FnOnce() -> Result<Vec<u8>, String> + Send + 'static,
    ) {
        let dir = Some(self.dir.clone());
        let (tx, rx) = channel();
        self.saving = Some(rx);
        let wake = Arc::clone(&self.wake);
        std::thread::spawn(move || {
            let outcome = dialogs
                .save_blocking(title, filter, &name, dir)
                .map(|path| {
                    let bytes = bytes()?;
                    write_atomically(&path, &bytes)
                        .map(|()| path.clone())
                        .map_err(|e| format!("could not save {}: {e}", path.display()))
                });
            let _ = tx.send(outcome);
            wake();
        });
    }

    pub fn csv_notes(&mut self, units: &str) -> Vec<String> {
        let names = [self.group_name(Group::One), self.group_name(Group::Two)]
            .map(|n| n.replace(['\r', '\n'], " "));
        match self.report() {
            Ok(r) => {
                let t = &r.test;
                let how = if t.exact {
                    "every labelling"
                } else {
                    "random labellings, fixed seed"
                };
                let unit = if r.distance.unit() == Unit::Length {
                    format!(" {units}")
                } else {
                    String::new()
                };
                vec![
                    format!(
                        "group test: PERMANOVA (Anderson 2001) on {}, read from each pair in name order; {} n={}, {} n={}",
                        r.distance.csv_name(),
                        names[0],
                        t.sizes[0],
                        names[1],
                        t.sizes[1]
                    ),
                    format!(
                        "pseudo-F {}, p {} over {} labellings ({how}); smallest possible p {}",
                        t.pseudo_f, t.p, t.labellings, t.smallest_p
                    ),
                    format!(
                        "mean {}{unit}: within {} {} ({} pairs), within {} {} ({} pairs), between {} ({} pairs)",
                        r.distance.csv_name(),
                        names[0],
                        r.means.within[0],
                        r.means.pairs[0],
                        names[1],
                        r.means.within[1],
                        r.means.pairs[1],
                        r.means.between,
                        r.means.pairs[2]
                    ),
                    "the test and means read each pair compared in name order; a row across \
                     groups whose s1 is not first by name was compared again that way round, so \
                     its numbers can differ slightly from what the test read"
                        .to_string(),
                ]
            }
            Err(NoTest::TooFew) => {
                vec!["group test: none (fewer than two animals in a group)".into()]
            }
            Err(NoTest::Missing(i, j)) => vec![format!(
                "group test: none ({} and {} have no numbers)",
                self.scan.animals[i].label, self.scan.animals[j].label
            )],
        }
    }

    pub fn rows(&self) -> Vec<Row<'_>> {
        pairs(self.scan.animals.len())
            .into_iter()
            .map(|(i, j)| {
                let (first, second) = oriented(&self.groups, i, j);
                Row {
                    first,
                    second,
                    outcome: self.results.get(Ordered {
                        surface1: first,
                        surface2: second,
                    }),
                }
            })
            .collect()
    }

    pub fn sorted(&self) -> Vec<Row<'_>> {
        let mut rows = self.rows();
        let column = self.sort;
        if column != Column::Order {
            let key = |r: &Row<'_>| match r.outcome {
                Some(Ok(n)) => column.most_different_first(n),
                _ => f64::INFINITY,
            };
            rows.sort_by(|a, b| key(a).total_cmp(&key(b)));
        }
        rows
    }

    pub fn save(&mut self, dialogs: FileDialogs, units: &str, notes: &[String]) {
        if self.saving.is_some() || self.results.is_empty() {
            return;
        }
        let rows: Vec<CsvRow<'_>> = self
            .rows()
            .iter()
            .map(|r| CsvRow {
                first: r.first,
                second: r.second,
                outcome: match r.outcome {
                    Some(Ok(n)) => PairOutcome::Numbers(n),
                    Some(Err(why)) => PairOutcome::Failed(why),
                    None => PairOutcome::NotCompared,
                },
            })
            .collect();
        let date = iso8601_utc(SystemTime::now());
        let header = CsvHeader {
            dir: &self.dir,
            units,
            date: &date,
            group_names: [self.group_name(Group::One), self.group_name(Group::Two)],
            notes,
        };
        let csv = to_csv(&header, &self.scan.animals, &self.groups, &rows);
        let name = format!("phenomesh-pairs-{}", folder_name(&self.dir));
        self.write_off_thread(
            dialogs,
            "Save the pairs as CSV",
            FileFilter {
                name: "CSV",
                extension: "csv",
            },
            name,
            move || Ok(csv.into_bytes()),
        );
    }
}

fn folder_name(dir: &Path) -> String {
    dir.file_name().map_or_else(
        || "folder".to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

pub enum Action {
    Close,
    Open {
        paths: [PathBuf; 2],
        names: [String; 2],
    },
    Save,
    SaveMatrix,
}

pub fn window(
    ctx: &egui::Context,
    run: &mut FolderRun,
    units: &str,
    colours: [egui::Color32; 2],
    lut: &[[u8; 4]; 256],
) -> Option<Action> {
    let mut open = true;
    let mut action = None;
    egui::Window::new("Folder comparison")
        .id(egui::Id::new("folder_comparison"))
        .open(&mut open)
        .default_size([760.0, 520.0])
        .resizable(true)
        .show(ctx, |ui| {
            ui.small(run.dir.display().to_string());
            status(ui, run, units);
            let left_out: Vec<String> = run
                .scan
                .skipped
                .iter()
                .map(|s| format!("{}: {}", s.label, s.reason))
                .chain(
                    run.unreadable
                        .iter()
                        .map(|(i, e)| format!("{}: {e}", run.scan.animals[*i].label)),
                )
                .collect();
            if !left_out.is_empty() {
                egui::CollapsingHeader::new(format!("Left out: {}", left_out.len()))
                    .id_salt("folder_left_out")
                    .show(ui, |ui| {
                        for line in &left_out {
                            ui.small(line);
                        }
                    });
            }
            if run.scan.animals.len() >= 2 {
                groups(ui, run, units, colours);
            }
            ui.separator();
            if run.scan.animals.len() >= 2 {
                ui.horizontal(|ui| {
                    ui.scope(|ui| super::segmented(ui, |ui| {
                        ui.spacing_mut().item_spacing.x = super::VIEW_SWITCH_GAP;
                        for (view, label, about) in [
                            (View::Table, "Table", "Every pair with its numbers"),
                            (
                                View::Matrix,
                                "Matrix",
                                "Every animal against every other, coloured by one distance",
                            ),
                        ] {
                            let button = super::segment(ui, true, run.view == view, label);
                            if button.on_hover_text(about).clicked() {
                                run.view = view;
                            }
                        }
                    }));
                    if run.view == View::Matrix {
                        ui.add_space(12.0);
                        ui.label("Colour by");
                        distance_choice(ui, run, "folder_matrix_distance");
                    }
                });
            }
            let picked = match run.view {
                View::Table => table(ui, run, units, colours),
                View::Matrix => matrix_view(ui, run, units, colours, lut),
            };
            if let Some(a) = picked {
                action = Some(a);
            }
            ui.separator();
            ui.horizontal(|ui| {
                let can_save = !run.results.is_empty() && run.saving.is_none();
                if ui
                    .add_enabled(can_save, egui::Button::new("Save CSV…"))
                    .on_hover_text("Every pair with all its numbers, for a spreadsheet or a statistics program")
                    .clicked()
                {
                    action = Some(Action::Save);
                }
                if run.view == View::Matrix
                    && ui
                        .add_enabled(can_save, egui::Button::new("Save PNG…"))
                        .on_hover_text("The matrix as a picture, on the PNG background set under Export")
                        .clicked()
                {
                    action = Some(Action::SaveMatrix);
                }
                match &run.saved {
                    Some(Ok(path)) => {
                        ui.small(format!("Saved {}", path.display()));
                    }
                    Some(Err(e)) => {
                        ui.colored_label(ui.visuals().error_fg_color, e);
                    }
                    None => {}
                }
            });
        });
    if !open {
        action = Some(Action::Close);
    }
    action
}

fn status(ui: &mut egui::Ui, run: &mut FolderRun, units: &str) {
    let animals = run.scan.animals.len();
    let pairs = animals * animals.saturating_sub(1) / 2;
    if run.running() {
        ui.horizontal(|ui| {
            ui.spinner();
            let total = run.requested.len();
            ui.label(format!(
                "Comparing {} of {total}",
                total - run.pending() + 1
            ));
            if ui.button("Stop").clicked() {
                run.stop();
            }
        });
    } else if run.stopped() {
        ui.horizontal(|ui| {
            ui.label("Stopped; the pairs not compared are left blank.");
            if ui.button("Continue").clicked() {
                run.resume();
            }
        });
    } else if animals < 2 {
        ui.label("A folder comparison needs at least two animals: one mesh file per subfolder.");
        return;
    } else {
        ui.label(format!(
            "{pairs} pairs of {animals} animals, each aligned with the Rigid fit."
        ));
    }
    let voxel = run.voxel.map_or_else(
        || "the finest animal's default voxel".to_string(),
        |v| {
            format!(
                "one {} voxel (the finest animal's default)",
                notation::quantity(Some(f64::from(v)), Measure::new(Unit::Length, units))
            )
        },
    );
    ui.small(format!(
        "Dice and Jaccard are counted on {voxel} for every pair. Pairs within a group show how \
         much animals differ anyway; set them against the pairs between groups. Click a column \
         to sort by it."
    ));
}

fn groups(ui: &mut egui::Ui, run: &mut FolderRun, units: &str, colours: [egui::Color32; 2]) {
    egui::CollapsingHeader::new("Groups")
        .id_salt("folder_groups")
        .default_open(true)
        .show(ui, |ui| {
            ui.small(
                "Click an animal to put it in group 1, group 2 or neither. Across groups the \
                 group 1 animal is the reference (Surface 1); within a group, or ungrouped, the \
                 first by name.",
            );
            ui.horizontal(|ui| {
                for group in [Group::One, Group::Two] {
                    dot(ui, colours[group.index()]);
                    let hint = DEFAULT_GROUP_NAMES[group.index()];
                    ui.add(
                        egui::TextEdit::singleline(&mut run.typed_group_names[group.index()])
                            .hint_text(hint)
                            .char_limit(super::names::MAX_CHARS)
                            .desired_width(110.0),
                    )
                    .on_hover_text(format!("The name of {}", hint.to_lowercase()));
                    let count = run.groups.iter().filter(|g| **g == Some(group)).count();
                    ui.small(match count {
                        1 => "1 animal".to_string(),
                        n => format!("{n} animals"),
                    });
                    ui.add_space(12.0);
                }
            });
            let mut change = None;
            ui.horizontal_wrapped(|ui| {
                for (i, animal) in run.scan.animals.iter().enumerate() {
                    let group = run.groups[i];
                    let mut button = egui::Button::new(&animal.label);
                    if let Some(g) = group {
                        let fill = colours[g.index()];
                        button = egui::Button::new(
                            egui::RichText::new(&animal.label).color(ink_on(fill)),
                        )
                        .fill(fill);
                    }
                    let hover = match group {
                        Some(g) => format!("In {}; click to move it on", run.group_name(g)),
                        None => "In no group; click to put it in group 1".to_string(),
                    };
                    if ui.add(button).on_hover_text(hover).clicked() {
                        change = Some((i, next_group(group)));
                    }
                }
            });
            if let Some((i, group)) = change {
                run.set_group(i, group);
            }
            report(ui, run, units);
        });
}

fn distance_choice(ui: &mut egui::Ui, run: &mut FolderRun, id: &str) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(run.test_distance.label())
        .show_ui(ui, |ui| {
            for d in Distance::ALL {
                ui.selectable_value(&mut run.test_distance, d, d.label());
            }
        })
        .response
        .on_hover_text(
            "Read from each pair compared in name order, so putting animals in groups does not \
             change the distances",
        );
}

fn matrix_view(
    ui: &mut egui::Ui,
    run: &FolderRun,
    units: &str,
    colours: [egui::Color32; 2],
    lut: &[[u8; 4]; 256],
) -> Option<Action> {
    let m = run.matrix(units);
    let measure = Measure::new(run.test_distance.unit(), units);
    let clicked = egui::ScrollArea::both()
        .id_salt("folder_matrix")
        .max_height(room_above_save_row(ui))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let clicked = matrix::show(ui, &m, colours, lut, |v| {
                notation::quantity(Some(v), measure)
            });
            ui.small(
                "Inside the outlined blocks: pairs within a group. Outside: pairs between \
                 groups. Each pair as compared in name order; a cross marks a pair with no number.",
            );
            clicked
        })
        .inner?;
    let (a, b) = oriented(
        &run.groups,
        clicked.0.min(clicked.1),
        clicked.0.max(clicked.1),
    );
    let (a, b) = (&run.scan.animals[a], &run.scan.animals[b]);
    Some(Action::Open {
        paths: [a.path.clone(), b.path.clone()],
        names: [a.label.clone(), b.label.clone()],
    })
}

fn room_above_save_row(ui: &egui::Ui) -> f32 {
    (ui.ctx().content_rect().bottom() - ui.cursor().top() - FOOTER_ROOM).max(MIN_TABLE_HEIGHT)
}

fn p_text(p: f64) -> String {
    let decimals = (1.0 - p.log10().floor()).clamp(1.0, 8.0) as usize;
    format!("{p:.decimals$}")
}

fn report(ui: &mut egui::Ui, run: &mut FolderRun, units: &str) {
    let running = run.running();
    let report = run.report();
    let r = match report {
        Ok(r) => r,
        Err(NoTest::TooFew) => {
            ui.small("Put at least two animals in each group to compare the groups.");
            return;
        }
        Err(NoTest::Missing(i, j)) => {
            ui.small(if running {
                "The groups are compared once their pairs are.".to_string()
            } else {
                format!(
                    "No test: {} and {} have no numbers.",
                    run.scan.animals[i].label, run.scan.animals[j].label
                )
            });
            return;
        }
    };
    ui.horizontal(|ui| {
        ui.label("Compare the groups on");
        distance_choice(ui, run, "folder_test_distance");
    });
    let value = |v: f64| notation::quantity(Some(v), Measure::new(r.distance.unit(), units));
    let names = [run.group_name(Group::One), run.group_name(Group::Two)];
    let m = &r.means;
    ui.label(format!(
        "On average: within {} {} ({} pairs), within {} {} ({} pairs), between the groups {} ({} pairs).",
        names[0],
        value(m.within[0]),
        m.pairs[0],
        names[1],
        value(m.within[1]),
        m.pairs[1],
        value(m.between),
        m.pairs[2]
    ));
    let t = &r.test;
    ui.label(
        egui::RichText::new(format!(
            "PERMANOVA on {}: pseudo-F {:.2}, p = {}",
            r.distance.label(),
            t.pseudo_f,
            p_text(t.p)
        ))
        .strong(),
    );
    let animals = t.sizes[0] + t.sizes[1];
    let over = if t.exact {
        format!(
            "p is counted over all {} ways to split the {animals} animals into {} and {}",
            t.labellings, t.sizes[0], t.sizes[1]
        )
    } else {
        format!(
            "p is counted over {} random ways to split the {animals} animals into {} and {} \
             (always the same ones)",
            t.labellings, t.sizes[0], t.sizes[1]
        )
    };
    ui.small(format!(
        "{over}; the smallest p these group sizes can give is {}. A small p says the animals \
         differ more between the groups than within them; one group varying more than the other \
         can give a small p too. Pairs share animals, so the averages carry no error bars.",
        p_text(t.smallest_p)
    ));
}

fn next_group(group: Option<Group>) -> Option<Group> {
    match group {
        None => Some(Group::One),
        Some(Group::One) => Some(Group::Two),
        Some(Group::Two) => None,
    }
}

fn ink_on(fill: egui::Color32) -> egui::Color32 {
    let [r, g, b, _] = fill.to_array();
    let luma = 0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b);
    if luma > 140.0 {
        egui::Color32::BLACK
    } else {
        egui::Color32::WHITE
    }
}

fn dot(ui: &mut egui::Ui, colour: egui::Color32) {
    let size = ui.text_style_height(&egui::TextStyle::Small);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    ui.painter()
        .circle_filled(rect.center(), size * 0.35, colour);
}

fn animal_cell(ui: &mut egui::Ui, run: &FolderRun, i: usize, colours: [egui::Color32; 2]) {
    let animal = &run.scan.animals[i];
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        match run.groups[i] {
            Some(g) => dot(ui, colours[g.index()]),
            None => {
                ui.add_space(ui.text_style_height(&egui::TextStyle::Small) + 4.0);
            }
        }
        ui.label(&animal.label)
            .on_hover_text(animal.path.display().to_string());
    });
}

fn table(
    ui: &mut egui::Ui,
    run: &mut FolderRun,
    units: &str,
    colours: [egui::Color32; 2],
) -> Option<Action> {
    let mut action = None;
    let length = |v: f64| notation::quantity(Some(v), Measure::new(Unit::Length, units));
    let ratio = |v: f64| notation::quantity(Some(v), Measure::new(Unit::Ratio, units));
    let mut sort = run.sort;
    let running = run.running();
    egui::ScrollArea::both()
        .max_height(room_above_save_row(ui))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            egui::Grid::new("folder_pairs")
                .striped(true)
                .num_columns(7)
                .spacing([14.0, 4.0])
                .show(ui, |ui| {
                    let mut heading = |ui: &mut egui::Ui,
                                       text: &str,
                                       column: Column,
                                       hover: &str| {
                        if ui
                            .selectable_label(sort == column, egui::RichText::new(text).strong())
                            .on_hover_text(hover)
                            .clicked()
                        {
                            sort = if sort == column {
                                Column::Order
                            } else {
                                column
                            };
                        }
                    };
                    heading(
                        ui,
                        "Animal 1",
                        Column::Order,
                        "The reference; the table's first order",
                    );
                    ui.strong("Animal 2").on_hover_text("Aligned onto animal 1");
                    heading(
                        ui,
                        "ASSD",
                        Column::Assd,
                        "Average distance between the surfaces; largest first",
                    );
                    heading(
                        ui,
                        "Hausdorff 95 %",
                        Column::Hd95,
                        "Distance that 95 % of the surfaces lie within; largest first",
                    );
                    heading(
                        ui,
                        "Dice",
                        Column::Dice,
                        "Overlap of the volumes, 1 when they coincide; smallest first",
                    );
                    heading(
                        ui,
                        "Volume 2 / 1",
                        Column::VolumeRatio,
                        "Animal 2's volume over animal 1's; farthest from 1 first",
                    );
                    ui.label("");
                    ui.end_row();
                    for r in run.sorted() {
                        animal_cell(ui, run, r.first, colours);
                        animal_cell(ui, run, r.second, colours);
                        match r.outcome {
                            Some(Ok(n)) => {
                                ui.label(length(n.assd));
                                ui.label(length(n.hd95));
                                ui.label(ratio(n.dice));
                                ui.label(ratio(n.volume_ratio_s2_s1));
                            }
                            Some(Err(e)) => {
                                for _ in 0..4 {
                                    ui.weak("—").on_hover_text(e);
                                }
                            }
                            None => {
                                let why = if running {
                                    "Being compared"
                                } else {
                                    "Not compared: the run was stopped"
                                };
                                for _ in 0..4 {
                                    ui.weak(if running { "…" } else { "—" }).on_hover_text(why);
                                }
                            }
                        }
                        let (a, b) = (&run.scan.animals[r.first], &run.scan.animals[r.second]);
                        if ui
                            .small_button("Open")
                            .on_hover_text(
                                "Open this pair in the main view, animal 1 as Surface 1, on the \
                                 folder's voxel; the surfaces take the animals' names",
                            )
                            .clicked()
                        {
                            action = Some(Action::Open {
                                paths: [a.path.clone(), b.path.clone()],
                                names: [a.label.clone(), b.label.clone()],
                            });
                        }
                        ui.end_row();
                    }
                });
        });
    run.sort = sort;
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::scan;
    use crate::test_support::{uv_sphere, TempDir};
    use std::time::{Duration, Instant};

    fn folder_of_spheres(tag: &str, radii: &[(&str, f32)]) -> TempDir {
        let dir = TempDir::new(tag);
        for (name, r) in radii {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            let mesh = uv_sphere(glam::Vec3::ZERO, *r, 24, 48);
            crate::stl::write_stl_binary(&dir.join(name).join("animal.stl"), &mesh).unwrap();
        }
        dir
    }

    fn finish(run: &mut FolderRun) {
        let start = Instant::now();
        while run.running() {
            assert!(start.elapsed() < Duration::from_secs(60), "timed out");
            std::thread::sleep(Duration::from_millis(5));
            run.poll();
        }
    }

    fn ok(outcome: Option<&Outcome>) -> &PairNumbers {
        outcome.unwrap().as_ref().unwrap()
    }

    #[test]
    fn every_pair_is_compared_on_one_voxel_sorted_on_request_and_saved_as_csv() {
        let dir = folder_of_spheres("folder-run", &[("A", 20.0), ("B", 21.0), ("C", 26.0)]);
        let mut run = FolderRun::start(dir.to_path_buf(), scan(&dir).unwrap(), || {});
        finish(&mut run);
        let rows = run.rows();
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| matches!(r.outcome, Some(Ok(_)))));
        assert!(!run.running() && !run.stopped());
        let voxel = run.voxel.unwrap();
        assert!(
            rows.iter().all(|r| ok(r.outcome).voxel == voxel),
            "one voxel"
        );

        run.sort = Column::Assd;
        let order: Vec<(usize, usize)> = run.sorted().iter().map(|r| (r.first, r.second)).collect();
        assert_eq!(order[0], (0, 2), "A and C differ most");
        assert_eq!(order[2], (0, 1), "A and B least");

        let path = dir.join("pairs.csv");
        run.save(FileDialogs::Answer(Some(path.clone())), "µm", &[]);
        let start = Instant::now();
        while run.saved.is_none() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
            run.poll();
        }
        assert_eq!(run.saved, Some(Ok(path.clone())));
        let csv = std::fs::read_to_string(&path).unwrap();
        assert_eq!(csv.lines().filter(|l| l.starts_with("A,")).count(), 2);
    }

    #[test]
    fn groups_turn_a_pair_round_and_leave_the_name_order_numbers_alone() {
        let dir = folder_of_spheres(
            "folder-groups",
            &[("A", 20.0), ("B", 21.0), ("C", 26.0), ("D", 27.0)],
        );
        let mut run = FolderRun::start(dir.to_path_buf(), scan(&dir).unwrap(), || {});
        finish(&mut run);
        let before = *ok(run.in_name_order(0, 2));
        run.set_group(0, Some(Group::Two));
        run.set_group(2, Some(Group::One));
        assert!(run.running(), "C and A are compared the other way round");
        finish(&mut run);
        assert_eq!(
            run.requested.len(),
            6 + 1,
            "only the pair across groups turns"
        );
        let rows = run.rows();
        let turned = rows.iter().find(|r| r.first == 2 && r.second == 0).unwrap();
        let turned = ok(turned.outcome);
        assert!(
            (turned.volume_ratio_s2_s1 * before.volume_ratio_s2_s1 - 1.0).abs() < 0.01,
            "C is now the reference: {turned:?} against {before:?}"
        );
        assert_eq!(*ok(run.in_name_order(0, 2)), before);
        assert!(rows
            .iter()
            .filter(|r| (r.first, r.second) != (2, 0))
            .all(|r| r.first < r.second));

        run.typed_group_names[1] = "  ".into();
        run.typed_group_names[0] = "Control".into();
        assert_eq!(run.group_name(Group::One), "Control");
        assert_eq!(run.group_name(Group::Two), "Group 2");
        run.set_group(0, None);
        assert!(!run.running(), "name order was compared already");
    }

    #[test]
    fn the_groups_are_tested_on_name_order_distances_and_the_csv_says_so() {
        let dir = folder_of_spheres(
            "folder-test",
            &[
                ("A", 20.0),
                ("B", 20.4),
                ("C", 26.0),
                ("D", 26.5),
                ("E", 23.0),
            ],
        );
        let mut run = FolderRun::start(dir.to_path_buf(), scan(&dir).unwrap(), || {});
        finish(&mut run);
        assert_eq!(run.report(), Err(NoTest::TooFew));
        assert_eq!(
            run.csv_notes("µm"),
            ["group test: none (fewer than two animals in a group)"]
        );

        for (i, g) in [
            (0, Group::Two),
            (1, Group::Two),
            (2, Group::One),
            (3, Group::One),
        ] {
            run.set_group(i, Some(g));
        }
        let early = run.report();
        assert!(early.is_ok(), "the name-order pairs are all in: {early:?}");
        finish(&mut run);
        let r = run.report().unwrap();
        assert_eq!(r, early.unwrap(), "turned pairs do not change the test");
        assert_eq!(r.test.sizes, [2, 2], "E is left out");
        assert_eq!(r.test.labellings, 6);
        assert!((r.test.p - 2.0 / 6.0).abs() < 1e-12, "{r:?}");
        assert!(r.means.between > 3.0 * r.means.within[0].max(r.means.within[1]));

        run.test_distance = Distance::OneMinusDice;
        let dice = run.report().unwrap();
        assert_eq!(dice.distance, Distance::OneMinusDice);
        assert!(dice.means.between < 1.0);

        run.typed_group_names = ["Small".into(), "Large".into()];
        let notes = run.csv_notes("µm");
        assert_eq!(notes.len(), 4);
        assert!(notes[3].starts_with("the test and means read each pair compared in name order"));
        assert!(notes[0].starts_with("group test: PERMANOVA (Anderson 2001) on 1 - dice"));
        assert!(notes[0].ends_with("Small n=2, Large n=2"), "{}", notes[0]);
        assert!(
            notes[1].contains("over 6 labellings (every labelling)"),
            "{}",
            notes[1]
        );
        assert!(
            notes[2].starts_with("mean 1 - dice: within Small"),
            "{}",
            notes[2]
        );
    }

    #[test]
    fn the_matrix_orders_animals_by_group_and_saves_as_a_png() {
        let dir = folder_of_spheres("folder-matrix", &[("A", 20.0), ("B", 24.0), ("C", 21.0)]);
        let mut run = FolderRun::start(dir.to_path_buf(), scan(&dir).unwrap(), || {});
        finish(&mut run);
        run.set_group(2, Some(Group::One));
        run.set_group(0, Some(Group::Two));
        run.typed_group_names[0] = "Small".into();
        let m = run.matrix("µm");
        assert_eq!(m.names, ["C", "A", "B"]);
        assert_eq!(m.animals, [2, 0, 1]);
        assert_eq!(m.title, "ASSD (µm)");
        assert_eq!(m.group_names, ["Small", "Group 2"]);
        let assd = |i, j| ok(run.in_name_order(i, j)).assd;
        assert_eq!(
            m.value(0, 1),
            Some(assd(0, 2)),
            "C against A, read in name order"
        );
        assert_eq!(m.value(1, 0), m.value(0, 1));
        assert_eq!(m.value(0, 0), None);
        assert!(m.ends.iter().all(|e| e.ends_with("µm")));

        let path = dir.join("matrix.png");
        let lut =
            crate::app::colormap::lut_sequential(crate::app::palette::SequentialScale::Viridis);
        run.save_matrix(
            FileDialogs::Answer(Some(path.clone())),
            "µm",
            lut,
            [[0, 114, 178], [230, 159, 0]],
            ExportBackground::White,
        );
        let start = Instant::now();
        while run.saved.is_none() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
            run.poll();
        }
        assert_eq!(run.saved, Some(Ok(path.clone())));
        let img = image::open(&path).unwrap();
        assert!(img.width() > 300);
    }

    #[test]
    fn the_matrix_colours_each_pair_by_its_distance_and_leaves_the_diagonal_blank() {
        let dir = folder_of_spheres(
            "folder-matrix-colours",
            &[("A", 20.0), ("B", 24.0), ("C", 21.0)],
        );
        let mut run = FolderRun::start(dir.to_path_buf(), scan(&dir).unwrap(), || {});
        finish(&mut run);
        let m = run.matrix("µm");
        assert_eq!(m.names, ["A", "B", "C"]);
        let assd = |i, j| ok(run.in_name_order(i, j)).assd;
        assert_eq!(m.range(), Some((assd(0, 2), assd(0, 1))));
        let lut: [[u8; 4]; 256] = std::array::from_fn(|i| [i as u8, 0, 0, 255]);
        for r in 0..3 {
            assert_eq!(m.colour(m.value(r, r), &lut), None, "row {r}");
        }
        assert_eq!(m.colour(m.value(0, 2), &lut), Some([0, 0, 0]));
        assert_eq!(m.colour(m.value(2, 0), &lut), Some([0, 0, 0]));
        assert_eq!(m.colour(m.value(1, 0), &lut), Some([255, 0, 0]));
    }

    #[test]
    fn p_values_keep_two_significant_figures() {
        assert_eq!(p_text(2.0 / 70.0), "0.029");
        assert_eq!(p_text(0.1), "0.10");
        assert_eq!(p_text(1.0), "1.0");
        assert_eq!(p_text(0.0001), "0.00010");
    }

    #[test]
    fn stopping_leaves_the_pairs_done_so_far_and_continue_finishes_them() {
        let names: Vec<(String, f32)> =
            (0..6).map(|i| (format!("S{i}"), 20.0 + i as f32)).collect();
        let named: Vec<(&str, f32)> = names.iter().map(|(n, r)| (n.as_str(), *r)).collect();
        let dir = folder_of_spheres("folder-stop", &named);
        let mut run = FolderRun::start(dir.to_path_buf(), scan(&dir).unwrap(), || {});
        assert_eq!(run.pending(), 15);
        run.stop();
        finish(&mut run);
        assert!(run.rows().iter().any(|r| r.outcome.is_none()));
        assert!(run.stopped() && !run.running());
        run.resume();
        finish(&mut run);
        assert!(run.rows().iter().all(|r| matches!(r.outcome, Some(Ok(_)))));
    }
}
