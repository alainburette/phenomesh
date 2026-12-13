pub mod runner;

use super::debounce::Debounce;
use super::palette::AutoOr;
use super::render::{Geometry, LayerKey};
use super::{
    describe_error, describe_inactive_fit_error, is_nudged, load_file, load_role, pick_shown,
    refine_available, total_pose, PerRole, Role,
};
use crate::align::{align, refine, AlignResult, FitKind, Nudge, PerFit, Similarity};
use crate::compare::{
    compare_fit, comparison_grid, metric_rows, nested_for_with_budget, posed_bounds,
    prepare_region, seed_glyphs_for_fit, CompareError, FitComparison, Prepared,
};
use crate::flow::{Cancelled, FlowOutcome, MAX_FLOW_CELLS};
use crate::grid::{
    clamp_voxel, default_voxel, voxel_too_coarse, GridError, GridSpec, COARSE_VOXEL_WARNING,
};
use crate::metrics::MetricRow;
use crate::nested::{cross_marks, NestedBuild, CROSS_LIFT_VOXELS};
use crate::nested::{select_strands, NestedSurfaces, SeedGlyph, SmoothedUnion, Strand};
use crate::obj::ObjRegion;
use crate::scene::PleiadScene;
use crate::smooth::SmoothedMesh;
use glam::Mat4;
use glam::Vec3;
use nested_slot::NestedSlot;
use runner::{JobKind, Jobs};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Instant;

#[derive(Clone, PartialEq)]
pub struct Pair {
    pub wt: Stamp<Prepared>,
    pub ko: Stamp<Prepared>,
}

impl Pair {
    pub fn of(wt: &Arc<Prepared>, ko: &Arc<Prepared>) -> Pair {
        Pair {
            wt: Stamp::of(wt),
            ko: Stamp::of(ko),
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct CompareKey {
    pub pair: Pair,
    pub fits: PerFit<AlignResult>,
    pub poses: PerFit<Similarity>,
    pub nudged: PerFit<bool>,
    pub voxel: f32,
}

pub struct Demand {
    pub nested: bool,
    pub crosses: bool,
    pub smoothing: bool,
    pub glyph_spacing: Option<f32>,
    pub max_gap: Option<f32>,
    pub cross_spacing: Option<f32>,
    pub cross_size: Option<f32>,
}

pub struct Comparisons {
    pub key: CompareKey,
    pub fits: PerFit<Result<FitComparison, String>>,
    pub rows: Vec<MetricRow>,
}

impl Comparisons {
    pub fn fit(&self, kind: FitKind) -> Option<&FitComparison> {
        self.fits[kind].as_ref().ok()
    }

    pub fn unavailable(&self, kind: FitKind) -> Option<&str> {
        self.fits[kind].as_ref().err().map(String::as_str)
    }
}

pub struct Stamp<T>(Weak<T>);

impl<T> Stamp<T> {
    pub fn of(source: &Arc<T>) -> Self {
        Stamp(Arc::downgrade(source))
    }

    pub fn is_current(&self, current: &Arc<T>) -> bool {
        std::ptr::eq(self.0.as_ptr(), Arc::as_ptr(current))
    }
}

impl<T> Clone for Stamp<T> {
    fn clone(&self) -> Self {
        Stamp(Weak::clone(&self.0))
    }
}

impl<T> PartialEq for Stamp<T> {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}

pub struct Glyphs {
    pub seeds: Arc<Vec<SeedGlyph>>,
    pub spacing: f32,
    pub strands: Strands,
}

impl Glyphs {
    pub fn new(seeds: Vec<SeedGlyph>, spacing: f32, max_gap: f32) -> Glyphs {
        let strands = Strands::select(&seeds, max_gap);
        Glyphs {
            seeds: Arc::new(seeds),
            spacing,
            strands,
        }
    }
}

pub struct Strands {
    pub max_gap: f32,
    pub lines: Vec<Strand>,
}

impl Strands {
    pub fn select(seeds: &[SeedGlyph], max_gap: f32) -> Strands {
        Strands {
            max_gap,
            lines: select_strands(seeds, max_gap),
        }
    }
}

pub struct NestedOutput {
    pub fit: FitKind,
    pub comparisons: Stamp<Comparisons>,
    pub surfaces: NestedSurfaces,
    pub intersection_normals: Vec<Vec3>,
    pub glyphs: Glyphs,
}

pub struct GlyphsOutput {
    pub surfaces: Stamp<NestedSurfaces>,
    pub glyphs: Glyphs,
}

pub struct StrandsOutput {
    pub seeds: Stamp<Vec<SeedGlyph>>,
    pub strands: Strands,
}

#[derive(Clone, PartialEq)]
pub struct CrossKey {
    pub surfaces: Stamp<NestedSurfaces>,
    pub smoothed: bool,
    pub voxel: f32,
    pub spacing: f32,
    pub size: f32,
}

enum DrawnUnion {
    Measured(Arc<NestedSurfaces>),
    Smoothed(Arc<SmoothedUnion>),
}

pub struct CrossesOutput {
    pub key: CrossKey,
    pub crosses: Vec<Strand>,
}

pub struct SmoothedObject {
    pub object: Stamp<Prepared>,
    pub smoothed: SmoothedMesh,
}

pub struct SmoothedNested {
    pub surfaces: Stamp<NestedSurfaces>,
    pub intersection: SmoothedMesh,
    pub union: Arc<SmoothedUnion>,
}

pub struct RefinedFit {
    pub kind: FitKind,
    pub key_at_start: CompareKey,
    pub fit: AlignResult,
}

#[derive(Clone)]
pub struct RegionChoice {
    pub path: PathBuf,
    pub regions: Arc<Vec<ObjRegion>>,
    pub sizes: Arc<Vec<Vec3>>,
    pub scene: Option<PleiadScene>,
}

pub enum JobOutput {
    Loaded {
        path: PathBuf,
        result: anyhow::Result<Arc<Prepared>>,
        regions: Option<RegionChoice>,
    },
    PickRegion {
        path: PathBuf,
        regions: Arc<Vec<ObjRegion>>,
        sizes: Arc<Vec<Vec3>>,
        scene: Option<PleiadScene>,
    },
    Aligned(Box<PerFit<AlignResult>>),
    Refined(Box<RefinedFit>),
    Compared(Result<Box<Comparisons>, CompareError>),
    Nested(Box<NestedOutput>),
    Glyphs(Box<GlyphsOutput>),
    Strands(Box<StrandsOutput>),
    SmoothedObjects(Vec<SmoothedObject>),
    SmoothedNested(Box<SmoothedNested>),
    Crosses(Box<CrossesOutput>),
    Panicked(String),
    #[cfg(test)]
    Test(u32),
}

impl fmt::Debug for JobOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JobOutput::Loaded { path, result, .. } => f
                .debug_struct("Loaded")
                .field("path", path)
                .field("ok", &result.is_ok())
                .finish(),
            JobOutput::PickRegion { path, regions, .. } => f
                .debug_struct("PickRegion")
                .field("path", path)
                .field("regions", &regions.len())
                .finish(),
            JobOutput::Aligned(_) => f.write_str("Aligned"),
            JobOutput::Refined(r) => f.debug_tuple("Refined").field(&r.kind).finish(),
            JobOutput::Compared(r) => f.debug_tuple("Compared").field(&r.is_ok()).finish(),
            JobOutput::Nested(n) => f.debug_tuple("Nested").field(&n.fit).finish(),
            JobOutput::Glyphs(g) => f
                .debug_tuple("Glyphs")
                .field(&g.glyphs.strands.lines.len())
                .finish(),
            JobOutput::Strands(s) => f
                .debug_tuple("Strands")
                .field(&s.strands.lines.len())
                .finish(),
            JobOutput::SmoothedObjects(o) => {
                f.debug_tuple("SmoothedObjects").field(&o.len()).finish()
            }
            JobOutput::SmoothedNested(_) => f.write_str("SmoothedNested"),
            JobOutput::Crosses(c) => f.debug_tuple("Crosses").field(&c.crosses.len()).finish(),
            JobOutput::Panicked(m) => f.debug_tuple("Panicked").field(m).finish(),
            #[cfg(test)]
            JobOutput::Test(n) => f.debug_tuple("Test").field(n).finish(),
        }
    }
}

fn load_error(path: &Path, e: &anyhow::Error) -> String {
    let unreadable = e
        .chain()
        .any(|cause| cause.downcast_ref::<std::io::Error>().is_some());
    let ext = path
        .extension()
        .and_then(|x| x.to_str())
        .map(str::to_ascii_lowercase);
    let next = if unreadable {
        "Check that the file is still there and can be read."
    } else if ext.as_deref() == Some("obj") {
        "Export it again from the software that made it; the OBJ needs faces."
    } else {
        "Export it again from the software that made it, or check that it opens in another mesh \
         viewer."
    };
    format!("{e:#}. {next}")
}

#[cfg(test)]
mod load_error_tests {
    use super::load_error;
    use std::path::Path;

    #[test]
    fn a_load_error_says_what_failed_and_what_to_try_next() {
        let bad = anyhow::anyhow!("vertex is cut short").context("a.stl is not a usable STL file");
        assert_eq!(
            load_error(Path::new("/x/a.stl"), &bad),
            "a.stl is not a usable STL file: vertex is cut short. Export it again from the \
             software that made it, or check that it opens in another mesh viewer."
        );
        let obj = anyhow::anyhow!("the OBJ file contains no faces");
        assert!(load_error(Path::new("/x/animal.OBJ"), &obj).ends_with("the OBJ needs faces."));
        let gone = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::NotFound))
            .context("cannot read /x/a.stl");
        assert!(load_error(Path::new("/x/a.stl"), &gone)
            .ends_with("Check that the file is still there and can be read."));
    }
}

#[cfg(test)]
impl PartialEq for JobOutput {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (JobOutput::Panicked(a), JobOutput::Panicked(b)) => a == b,
            #[cfg(test)]
            (JobOutput::Test(a), JobOutput::Test(b)) => a == b,
            _ => false,
        }
    }
}

enum Request<K> {
    Running(K),
    Failed(K),
}

impl<K> Request<K> {
    fn key(&self) -> &K {
        match self {
            Request::Running(k) | Request::Failed(k) => k,
        }
    }

    fn into_failed(self) -> Self {
        match self {
            Request::Running(k) | Request::Failed(k) => Request::Failed(k),
        }
    }
}

pub(super) struct CrossState {
    pub(super) key: CrossKey,
    pub(super) crosses: Vec<Strand>,
}

#[derive(PartialEq)]
struct NestedKey {
    fit: FitKind,
    comparisons: Stamp<Comparisons>,
}

pub struct NestedState {
    pub(super) fit: FitKind,
    pub(super) comparisons: Stamp<Comparisons>,
    pub(super) surfaces: Arc<NestedSurfaces>,
    pub(super) intersection_normals: Vec<Vec3>,
    pub(super) glyphs: Glyphs,
}

mod nested_slot {
    use super::{Comparisons, NestedState};
    use crate::align::FitKind;
    use std::sync::Arc;

    #[derive(Default)]
    pub(super) struct NestedSlot(Option<NestedState>);

    impl NestedSlot {
        pub(super) fn current(
            &self,
            fit: FitKind,
            comparisons: &Arc<Comparisons>,
        ) -> Option<&NestedState> {
            self.0
                .as_ref()
                .filter(|n| n.fit == fit && n.comparisons.is_current(comparisons))
        }

        pub(super) fn latest(&self) -> Option<&NestedState> {
            self.0.as_ref()
        }

        pub(super) fn latest_mut(&mut self) -> Option<&mut NestedState> {
            self.0.as_mut()
        }

        pub(super) fn set(&mut self, state: NestedState) {
            self.0 = Some(state);
        }

        pub(super) fn clear(&mut self) {
            self.0 = None;
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct StrandsKey {
    pub(super) seeds: Stamp<Vec<SeedGlyph>>,
    pub(super) max_gap: f32,
}

struct GridCheck {
    pose: Similarity,
    ko: Stamp<Prepared>,
    ko_bounds: (Vec3, Vec3),
    voxel: f32,
    result: Result<GridSpec, GridError>,
}

#[derive(Clone, Copy, Default)]
struct Settled {
    nudges: PerFit<Nudge>,
    voxel: AutoOr<f32>,
}

pub struct Results<'a> {
    pub fits: Option<&'a PerFit<AlignResult>>,
    pub active_fit: Option<&'a AlignResult>,
    pub comparisons: Option<&'a Arc<Comparisons>>,
    pub compare_error: Option<&'a str>,
    pub nested: Option<&'a NestedState>,
    pub nested_error: Option<&'a str>,
    pub fit_note: Option<&'a str>,
    pub grid: Option<&'a Result<GridSpec, GridError>>,
    pub voxel_error: Option<&'a GridError>,
    pub file_errors: &'a PerRole<Option<String>>,
}

pub struct ComparedPair<'a> {
    pub wt: &'a Arc<Prepared>,
    pub ko: &'a Arc<Prepared>,
    pub active: FitKind,
    pub comparisons: &'a Arc<Comparisons>,
}

impl<'a> ComparedPair<'a> {
    pub fn active_comparison(&self) -> Option<&'a FitComparison> {
        self.comparisons.fit(self.active)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stale<'a> {
    Settling,
    Running { numbers_stale: bool },
    Failed(&'a str),
}

impl Stale<'_> {
    pub fn numbers(self) -> bool {
        match self {
            Stale::Settling | Stale::Failed(_) => true,
            Stale::Running { numbers_stale } => numbers_stale,
        }
    }
}

pub struct Chain {
    crosses: Option<CrossState>,
    crosses_request: Option<Request<CrossKey>>,
    flow_budget: usize,
    glyph_debounce: Debounce,
    wt: Option<Arc<Prepared>>,
    ko: Option<Arc<Prepared>>,
    fits: Option<PerFit<AlignResult>>,
    active: FitKind,
    nudges: PerFit<Nudge>,
    voxel: AutoOr<f32>,
    settled: Settled,
    voxel_error: Option<GridError>,
    grid_check: Option<GridCheck>,
    comparisons: Option<Arc<Comparisons>>,
    compare_request: Option<Request<CompareKey>>,
    compare_error: Option<String>,
    fit_note: Option<String>,
    file_errors: PerRole<Option<String>>,
    opening: PerRole<Option<PathBuf>>,
    pending_regions: PerRole<Option<RegionChoice>>,
    parsed_regions: PerRole<Option<RegionChoice>>,
    changing_region: PerRole<bool>,
    jobs: Jobs,
    recompare: Debounce,
    nested: NestedSlot,
    nested_request: Option<NestedKey>,
    nested_error: Option<String>,
    strands_request: Option<StrandsKey>,
    smoothed_objects: PerRole<Option<SmoothedObject>>,
    smoothed_nested: Option<SmoothedNested>,
    smooth_objects_request: Option<Request<Vec<Stamp<Prepared>>>>,
    smooth_nested_request: Option<Request<Stamp<NestedSurfaces>>>,
}

impl Default for Chain {
    fn default() -> Self {
        Chain {
            crosses: None,
            crosses_request: None,
            flow_budget: MAX_FLOW_CELLS,
            glyph_debounce: Debounce::default(),
            wt: None,
            ko: None,
            fits: None,
            active: FitKind::Rigid,
            nudges: PerFit::default(),
            voxel: AutoOr::Auto,
            settled: Settled::default(),
            voxel_error: None,
            grid_check: None,
            comparisons: None,
            compare_request: None,
            compare_error: None,
            fit_note: None,
            file_errors: PerRole::default(),
            opening: PerRole::default(),
            pending_regions: PerRole::default(),
            parsed_regions: PerRole::default(),
            changing_region: PerRole::default(),
            jobs: Jobs::default(),
            recompare: Debounce::default(),
            nested: NestedSlot::default(),
            nested_request: None,
            nested_error: None,
            strands_request: None,
            smoothed_objects: PerRole::default(),
            smoothed_nested: None,
            smooth_objects_request: None,
            smooth_nested_request: None,
        }
    }
}

impl Chain {
    pub fn busy(&self) -> Vec<JobKind> {
        self.jobs.running_or_queued()
    }

    pub fn recompare_pending(&self) -> bool {
        self.recompare.pending()
    }

    /// Whether an edit is waiting out a debounce, so frames must keep coming to start its job.
    pub fn settling(&self) -> bool {
        self.recompare.pending() || self.glyph_debounce.pending()
    }

    pub fn set_waker(&mut self, waker: impl Fn() + Send + Sync + 'static) {
        self.jobs.set_waker(waker);
    }

    pub fn fresh(&self) -> Chain {
        Chain {
            jobs: self.jobs.fresh(),
            ..Chain::default()
        }
    }

    pub fn results(&self) -> Results<'_> {
        Results {
            fits: self.fits(),
            active_fit: self.active_fit(),
            comparisons: self.comparisons(),
            compare_error: self.compare_error(),
            nested: self.current_nested(),
            nested_error: self.nested_error.as_deref(),
            fit_note: self.fit_note.as_deref(),
            grid: self.grid_check.as_ref().map(|g| &g.result),
            voxel_error: self.voxel_error.as_ref(),
            file_errors: &self.file_errors,
        }
    }

    pub fn compared_pair(&self) -> Option<ComparedPair<'_>> {
        self.active_fit()?;
        Some(ComparedPair {
            wt: self.wt.as_ref()?,
            ko: self.ko.as_ref()?,
            active: self.active,
            comparisons: self.comparisons()?,
        })
    }

    pub fn stale(&self) -> Option<Stale<'_>> {
        let busy = self.busy();
        let error = self.compare_error();
        if self.recompare_pending() {
            Some(Stale::Settling)
        } else if !busy.is_empty() {
            let numbers_stale = busy.iter().any(|k| k.affects_numbers()) || error.is_some();
            Some(Stale::Running { numbers_stale })
        } else {
            error.map(Stale::Failed)
        }
    }

    pub(super) fn object(&self, role: Role) -> Option<&Arc<Prepared>> {
        match role {
            Role::Wt => self.wt.as_ref(),
            Role::Ko => self.ko.as_ref(),
        }
    }

    pub(super) fn active(&self) -> FitKind {
        self.active
    }

    pub(super) fn nudge(&self, kind: FitKind) -> Nudge {
        self.nudges[kind]
    }

    pub(super) fn voxel(&self) -> AutoOr<f32> {
        self.voxel
    }

    pub(super) fn reading(&self, role: Role) -> Option<&Path> {
        self.opening[role].as_deref()
    }

    fn shown_pair(&self) -> Option<Pair> {
        let changing = [Role::Wt, Role::Ko]
            .into_iter()
            .any(|r| self.changing_region[r] && self.jobs.result_pending(r.load_kind()));
        if changing {
            return None;
        }
        Some(Pair::of(self.wt.as_ref()?, self.ko.as_ref()?))
    }

    fn fits(&self) -> Option<&PerFit<AlignResult>> {
        self.fits.as_ref().filter(|_| self.shown_pair().is_some())
    }

    fn comparisons(&self) -> Option<&Arc<Comparisons>> {
        let pair = self.shown_pair()?;
        self.comparisons.as_ref().filter(|c| c.key.pair == pair)
    }

    fn compare_error(&self) -> Option<&str> {
        self.compare_error
            .as_deref()
            .filter(|_| self.shown_pair().is_some())
    }

    fn active_fit(&self) -> Option<&AlignResult> {
        Some(&self.fits()?[self.active])
    }

    pub(super) fn ko_model(&self) -> Option<Mat4> {
        self.ko.as_ref()?;
        Some(self.total_pose(self.active)?.to_mat4())
    }

    pub(super) fn total_pose(&self, kind: FitKind) -> Option<Similarity> {
        let fits = self.fits()?;
        Some(total_pose(
            &fits[kind].pose,
            &self.nudges[kind],
            self.ko.as_ref()?.volume_centroid,
        ))
    }

    pub(super) fn total_poses(&self) -> Option<PerFit<Similarity>> {
        Some(PerFit::from([
            self.total_pose(FitKind::Rigid)?,
            self.total_pose(FitKind::Scaled)?,
            self.total_pose(FitKind::AsExported)?,
        ]))
    }

    fn compare_key_for(&self, nudges: PerFit<Nudge>, voxel: AutoOr<f32>) -> Option<CompareKey> {
        let (wt, ko, fits) = (self.wt.as_ref()?, self.ko.as_ref()?, self.fits?);
        Some(CompareKey {
            pair: Pair::of(wt, ko),
            fits,
            poses: PerFit::from_fn(|k| total_pose(&fits[k].pose, &nudges[k], ko.volume_centroid)),
            nudged: nudges.map(|n| is_nudged(&n)),
            voxel: voxel.or(default_voxel(wt.mean_wall_thickness)),
        })
    }

    fn live_compare_key(&self) -> Option<CompareKey> {
        self.compare_key_for(self.nudges, self.voxel)
    }

    fn settled_compare_key(&self) -> Option<CompareKey> {
        self.compare_key_for(self.settled.nudges, self.settled.voxel)
    }

    fn settle(&mut self) {
        self.settled = Settled {
            nudges: self.nudges,
            voxel: self.voxel,
        };
        self.recompare.cancel();
    }

    pub(super) fn centroid_offsets(&self) -> Option<PerFit<f64>> {
        let (wt, ko) = (self.wt.as_ref()?, self.ko.as_ref()?);
        Some(
            self.total_poses()?
                .map(|pose| (pose.apply_f64(ko.volume_centroid) - wt.volume_centroid).length()),
        )
    }

    pub fn set_nudge(&mut self, kind: FitKind, nudge: Nudge, now: Instant) {
        if self.nudges[kind] == nudge {
            return;
        }
        self.nudges[kind] = nudge;
        self.request_recompare(now);
    }

    pub fn reset_nudge(&mut self, now: Instant) {
        self.set_nudge(self.active, Nudge::default(), now);
    }

    pub fn fit_unavailable(&self, kind: FitKind) -> Option<&str> {
        self.comparisons()?.unavailable(kind)
    }

    pub fn select_fit(&mut self, kind: FitKind) -> bool {
        if self.fit_unavailable(kind).is_some() {
            return false;
        }
        self.active = kind;
        self.fit_note = None;
        true
    }

    pub fn restore_fit(&mut self, fit: FitKind) {
        if !self.select_fit(fit) {
            self.active = fit;
            self.leave_unavailable_fit();
        }
    }

    fn leave_unavailable_fit(&mut self) {
        let from = self.active;
        let Some(reason) = self.fit_unavailable(from).map(String::from) else {
            return;
        };
        let to = FitKind::ALL
            .into_iter()
            .find(|k| self.fit_unavailable(*k).is_none())
            .unwrap_or(FitKind::Rigid);
        self.active = to;
        self.fit_note = Some(format!(
            "{} is not available ({reason}); showing {}.",
            from.label(),
            to.label()
        ));
    }

    pub fn refine_enabled(&self) -> bool {
        refine_available(self.active)
            && self.fits().is_some()
            && !self.jobs.running_or_queued().contains(&JobKind::Align)
    }

    pub fn refine_from_here(&mut self) {
        if !refine_available(self.active) {
            return;
        }
        let (Some(wt), Some(ko), Some(key_at_start)) =
            (self.wt.clone(), self.ko.clone(), self.live_compare_key())
        else {
            return;
        };
        let kind = self.active;
        let from = key_at_start.poses[kind];
        self.jobs.submit(JobKind::Align, move |_| {
            let fit = refine(&wt.mesh, &wt.index, &ko.mesh, &ko.index, kind, from);
            Ok(JobOutput::Refined(Box::new(RefinedFit {
                kind,
                key_at_start,
                fit,
            })))
        });
    }

    pub(super) fn wt_wall(&self) -> Option<f64> {
        Some(self.wt.as_ref()?.mean_wall_thickness)
    }

    pub(super) fn wt_default_voxel(&self) -> Option<f32> {
        Some(default_voxel(self.wt_wall()?))
    }

    pub(super) fn current_voxel(&self) -> Option<f32> {
        Some(self.voxel.or(self.wt_default_voxel()?))
    }

    pub fn voxel_setting(&self) -> AutoOr<f32> {
        self.voxel
    }

    pub fn restore_voxel(&mut self, voxel: AutoOr<f32>) {
        match voxel {
            AutoOr::Auto => {
                self.voxel = AutoOr::Auto;
                self.voxel_error = None;
            }
            AutoOr::Set(v) if Some(v) == self.current_voxel() => self.voxel = AutoOr::Set(v),
            AutoOr::Set(v) => {
                self.accept_voxel(v);
            }
        }
    }

    pub fn set_voxel(&mut self, requested: f32, now: Instant) {
        if self.accept_voxel(requested) {
            self.request_recompare(now);
        }
    }

    fn accept_voxel(&mut self, requested: f32) -> bool {
        let Some(wt) = self.wt.clone() else {
            return false;
        };
        let voxel = clamp_voxel(requested, default_voxel(wt.mean_wall_thickness));
        self.refresh_grid_check();
        let refusal = self
            .grid_check
            .as_ref()
            .and_then(|g| comparison_grid(&wt.mesh, g.ko_bounds, voxel).err());
        match refusal {
            None => {
                self.voxel = AutoOr::Set(voxel);
                self.voxel_error = None;
                true
            }
            Some(e) => {
                self.voxel_error = Some(e);
                false
            }
        }
    }

    pub(super) fn refresh_grid_check(&mut self) {
        let (Some(wt), Some(ko), Some(key)) =
            (self.wt.clone(), self.ko.clone(), self.live_compare_key())
        else {
            self.grid_check = None;
            return;
        };
        let (pose, voxel) = (key.poses[self.active], key.voxel);
        let same_ko = |g: &GridCheck| g.pose == pose && g.ko == key.pair.ko;
        let ko_bounds = match &self.grid_check {
            Some(g) if same_ko(g) => {
                if g.voxel == voxel {
                    return;
                }
                g.ko_bounds
            }
            _ => posed_bounds(&ko.mesh, &pose),
        };
        self.grid_check = Some(GridCheck {
            pose,
            ko: key.pair.ko,
            ko_bounds,
            voxel,
            result: comparison_grid(&wt.mesh, ko_bounds, voxel),
        });
    }

    pub(super) fn voxel_warning(&self) -> Option<&'static str> {
        voxel_too_coarse(self.current_voxel()?, self.wt_wall()?).then_some(COARSE_VOXEL_WARNING)
    }

    pub(super) fn shown(&self) -> PerRole<Option<&Arc<Prepared>>> {
        let ko = self.ko.as_ref().filter(|_| self.active_fit().is_some());
        PerRole([self.wt.as_ref(), ko])
    }

    fn crosses_key(&self, demand: &Demand) -> Option<CrossKey> {
        let (n, smooth) = self.drawn_nested(demand.smoothing)?;
        Some(CrossKey {
            surfaces: Stamp::of(&n.surfaces),
            smoothed: smooth.is_some(),
            voxel: self.comparison_voxel()?,
            spacing: demand.cross_spacing?,
            size: demand.cross_size?,
        })
    }

    pub(super) fn crosses_for(&self, demand: &Demand) -> Option<&CrossState> {
        let want = self.crosses_key(demand)?;
        self.crosses.as_ref().filter(|c| c.key == want)
    }

    pub(super) fn glyphs_at(&self, spacing: Option<f32>) -> Option<&Glyphs> {
        let n = self.current_nested()?;
        let c = self.comparisons()?;
        let current =
            Some(c.key.voxel) == self.current_voxel() && Some(n.glyphs.spacing) == spacing;
        current.then_some(&n.glyphs)
    }

    fn drawn_nested(&self, smoothing: bool) -> Option<(&NestedState, Option<&SmoothedNested>)> {
        let n = self.current_nested()?;
        let smooth = self.smoothed_nested_of(&n.surfaces).filter(|_| smoothing);
        Some((n, smooth))
    }

    fn current_nested(&self) -> Option<&NestedState> {
        let c = self.comparisons()?;
        self.nested.current(self.active, c)
    }

    pub(super) fn comparison_voxel(&self) -> Option<f32> {
        let c = self.comparisons()?;
        Some(c.fit(self.active)?.wt_occ.spec.voxel)
    }

    pub(super) fn flow_note(&self) -> Option<String> {
        match &*self.current_nested()?.surfaces.flow {
            FlowOutcome::Ready(_) => None,
            FlowOutcome::Unavailable(why) => Some(format!(
                "Curves unavailable: {why}; showing straight lines."
            )),
        }
    }

    pub(super) fn shown_mesh(
        &self,
        key: LayerKey,
        smoothing: bool,
    ) -> Option<(Geometry<'_>, bool)> {
        let on = smoothing;
        let shown = |raw, smooth| Some(pick_shown(raw, smooth, on));
        match key {
            LayerKey::Wt | LayerKey::Ko => {
                let role = if key == LayerKey::Wt {
                    Role::Wt
                } else {
                    Role::Ko
                };
                let p = self.object(role)?;
                shown((&p.mesh, &p.normals), self.smoothed_object(role))
            }
            LayerKey::Intersection | LayerKey::Union => {
                let (n, smooth) = self.drawn_nested(on)?;
                if key == LayerKey::Intersection {
                    shown(
                        (&n.surfaces.intersection, &n.intersection_normals),
                        smooth.map(|m| &m.intersection),
                    )
                } else {
                    let union = &n.surfaces.union;
                    shown(
                        (union.mesh(), union.normals()),
                        smooth.map(|m| m.union.mesh()),
                    )
                }
            }
        }
    }

    pub(super) fn smoothed_object(&self, role: Role) -> Option<&SmoothedMesh> {
        let cached = self.smoothed_objects[role].as_ref()?;
        let p = self.object(role)?;
        cached.object.is_current(p).then_some(&cached.smoothed)
    }

    pub(super) fn smoothed_nested_of(
        &self,
        surfaces: &Arc<NestedSurfaces>,
    ) -> Option<&SmoothedNested> {
        self.smoothed_nested
            .as_ref()
            .filter(|c| c.surfaces.is_current(surfaces))
    }

    pub fn open(&mut self, role: Role, path: PathBuf) {
        self.open_region(role, path, None);
    }

    pub fn open_region(&mut self, role: Role, path: PathBuf, region: Option<String>) {
        self.opening[role] = Some(path.clone());
        self.jobs.submit(role.load_kind(), move |_| {
            Ok(load_file(path, region.as_deref()))
        });
    }

    pub fn settled_with_a_surface(&self) -> bool {
        let settled = [Role::Wt, Role::Ko].into_iter().all(|r| {
            self.opening[r].is_none()
                && self.pending_regions[r].is_none()
                && !self.changing_region[r]
                && !self.jobs.result_pending(r.load_kind())
        });
        settled && (self.wt.is_some() || self.ko.is_some())
    }

    pub fn can_swap(&self) -> bool {
        self.settled_with_a_surface()
    }

    pub fn swap(&mut self) -> bool {
        if !self.can_swap() {
            return false;
        }
        std::mem::swap(&mut self.wt, &mut self.ko);
        self.file_errors.swap();
        self.parsed_regions.swap();
        self.smoothed_objects.swap();
        self.voxel = AutoOr::Auto;
        self.invalidate_pair();
        self.submit_align();
        true
    }

    pub(super) fn region_choices(&self) -> &PerRole<Option<RegionChoice>> {
        &self.pending_regions
    }

    pub(super) fn opening_file(&self, role: Role) -> Option<&Path> {
        let picking = self.pending_regions[role].as_ref();
        (self.opening[role].as_deref()).or(picking.map(|choice| choice.path.as_path()))
    }

    pub fn choose_region(&mut self, role: Role, index: usize) {
        let Some(choice) = self.pending_regions[role].take() else {
            return;
        };
        if index >= choice.regions.len() {
            self.pending_regions[role] = Some(choice);
            return;
        }
        self.changing_region[role] = true;
        self.jobs.submit(role.load_kind(), move |_| {
            let region = choice.regions[index].clone();
            let result = prepare_region(
                choice.path.clone(),
                Some(region.name),
                choice.scene.clone(),
                region.mesh,
            )
            .map(Arc::new);
            Ok(JobOutput::Loaded {
                path: choice.path.clone(),
                result,
                regions: Some(choice),
            })
        });
    }

    pub fn change_region(&mut self, role: Role) {
        if self.can_change_region(role) {
            self.pending_regions[role] = self.parsed_regions[role].clone();
        }
    }

    pub fn cancel_region_choice(&mut self, role: Role) {
        self.pending_regions[role] = None;
    }

    pub fn can_change_region(&self, role: Role) -> bool {
        self.object(role).is_some()
            && self.parsed_regions[role]
                .as_ref()
                .is_some_and(|c| c.regions.len() > 1)
    }

    pub fn atlas_mismatch(&self) -> bool {
        match (
            self.wt.as_ref().and_then(|w| w.scene.as_ref()),
            self.ko.as_ref().and_then(|k| k.scene.as_ref()),
        ) {
            (Some(a), Some(b)) => a.atlas != b.atlas,
            _ => false,
        }
    }

    pub fn request_nested_rebuild(&mut self, now: Instant) {
        self.glyph_debounce.touch(now);
    }

    pub fn request_recompare(&mut self, now: Instant) {
        self.recompare.touch(now);
    }

    pub(super) fn pump(
        &mut self,
        now: Instant,
        demand: impl FnOnce(&Chain, bool) -> Demand,
    ) -> bool {
        let pair_changed = self.apply_finished(now);
        let demand = demand(self, pair_changed);
        self.start_missing(&demand, now);
        pair_changed
    }

    fn apply_finished(&mut self, now: Instant) -> bool {
        let mut pair_changed = false;
        Jobs::apply_outputs(
            self,
            |chain| &mut chain.jobs,
            |chain, kind, output| pair_changed |= chain.apply(kind, output),
        );
        if self.recompare.due(now) {
            self.settle();
        }
        self.sync_compare_job();
        pair_changed
    }

    fn start_missing(&mut self, demand: &Demand, now: Instant) {
        if self.glyph_debounce.due(now) {
            self.rebuild_glyphs(demand);
        }
        self.sync_nested_job(demand);
        self.sync_strands_job(demand);
        self.sync_crosses_job(demand);
        self.sync_smooth_jobs(demand);
    }

    fn apply(&mut self, kind: JobKind, output: JobOutput) -> bool {
        match output {
            JobOutput::Loaded {
                path,
                result,
                regions,
            } => {
                let role = load_role(kind);
                self.opening[role] = None;
                self.changing_region[role] = false;
                match result {
                    Ok(prepared) => {
                        self.pending_regions[role] = None;
                        self.parsed_regions[role] = regions;
                        self.accept_object(role, prepared);
                        return true;
                    }
                    Err(e) => {
                        log::warn!("loading {} failed: {e:#}", path.display());
                        self.file_errors[role] = Some(load_error(&path, &e));
                    }
                }
            }
            JobOutput::PickRegion {
                path,
                regions,
                sizes,
                scene,
            } => {
                let role = load_role(kind);
                self.file_errors[role] = None;
                self.opening[role] = None;
                self.changing_region[role] = false;
                self.pending_regions[role] = Some(RegionChoice {
                    path,
                    regions,
                    sizes,
                    scene,
                });
            }
            JobOutput::Aligned(fits) => {
                self.fits = Some(*fits);
                self.settle();
            }
            JobOutput::Refined(refined) => {
                let RefinedFit {
                    kind,
                    key_at_start,
                    fit,
                } = *refined;
                let same_pose = self.live_compare_key().is_some_and(|now| {
                    now.pair == key_at_start.pair && now.poses[kind] == key_at_start.poses[kind]
                });
                if let Some(fits) = self.fits.as_mut().filter(|_| same_pose) {
                    fits[kind] = fit;
                    self.nudges[kind] = Nudge::default();
                    self.settle();
                }
            }
            JobOutput::Compared(Ok(c)) => {
                self.comparisons = Some(Arc::new(*c));
                self.compare_request = None;
                self.compare_error = None;
                self.leave_unavailable_fit();
            }
            JobOutput::Compared(Err(e)) => {
                self.compare_error = Some(describe_error(&e));
                self.compare_request = self.compare_request.take().map(Request::into_failed);
            }
            JobOutput::Nested(out) => self.accept_nested(*out),
            JobOutput::Glyphs(out) => self.accept_glyphs(*out),
            JobOutput::Strands(out) => self.accept_strands(*out),
            JobOutput::SmoothedObjects(out) => self.accept_smoothed_objects(out),
            JobOutput::SmoothedNested(out) => self.accept_smoothed_nested(*out),
            JobOutput::Crosses(out) => self.accept_crosses(*out),
            JobOutput::Panicked(msg) => match kind {
                JobKind::LoadWt | JobKind::LoadKo => {
                    let role = load_role(kind);
                    self.file_errors[role] = Some(format!(
                        "Phenomesh failed while reading this file ({msg}). This is a fault in \
                         Phenomesh, not in the file: try opening it again."
                    ));
                    self.changing_region[role] = false;
                }
                JobKind::Align => {
                    self.compare_error = Some(format!("internal error: {msg}"));
                }
                JobKind::Compare => {
                    self.compare_error = Some(format!("internal error: {msg}"));
                    self.compare_request = self.compare_request.take().map(Request::into_failed);
                }
                JobKind::Nested | JobKind::Strands => {
                    self.nested_error = Some(format!("internal error: {msg}"));
                }
                JobKind::SmoothObjects => {
                    log::warn!("smoothing failed: {msg}");
                    self.smooth_objects_request =
                        self.smooth_objects_request.take().map(Request::into_failed);
                }
                JobKind::SmoothNested => {
                    log::warn!("smoothing failed: {msg}");
                    self.smooth_nested_request =
                        self.smooth_nested_request.take().map(Request::into_failed);
                }
                JobKind::Crosses => {
                    log::warn!("placing crosses failed: {msg}");
                    self.crosses_request = self.crosses_request.take().map(Request::into_failed);
                }
            },
            #[cfg(test)]
            JobOutput::Test(_) => {}
        }
        false
    }

    fn accept_nested(&mut self, out: NestedOutput) {
        let current = self
            .comparisons
            .as_ref()
            .is_some_and(|c| out.comparisons.is_current(c));
        if !current || out.fit != self.active {
            return;
        }
        self.nested_error = None;
        self.nested.set(NestedState {
            fit: out.fit,
            comparisons: out.comparisons,
            surfaces: Arc::new(out.surfaces),
            intersection_normals: out.intersection_normals,
            glyphs: out.glyphs,
        });
    }

    fn accept_glyphs(&mut self, out: GlyphsOutput) {
        let Some(state) = self.nested.latest_mut() else {
            return;
        };
        if !out.surfaces.is_current(&state.surfaces) {
            return;
        }
        state.glyphs = out.glyphs;
    }

    fn accept_strands(&mut self, out: StrandsOutput) {
        let Some(state) = self.nested.latest_mut() else {
            return;
        };
        if !out.seeds.is_current(&state.glyphs.seeds) {
            return;
        }
        state.glyphs.strands = out.strands;
    }

    fn sync_strands_job(&mut self, demand: &Demand) {
        let (Some(state), Some(max_gap)) = (self.nested.latest(), demand.max_gap) else {
            return;
        };
        if state.glyphs.strands.max_gap == max_gap {
            return;
        }
        let seeds = Arc::clone(&state.glyphs.seeds);
        let key = StrandsKey {
            seeds: Stamp::of(&seeds),
            max_gap,
        };
        if self.strands_request.as_ref() == Some(&key) {
            return;
        }
        self.strands_request = Some(key.clone());
        self.jobs.submit(JobKind::Strands, move |cancel| {
            cancel.check()?;
            Ok(JobOutput::Strands(Box::new(StrandsOutput {
                seeds: key.seeds,
                strands: Strands::select(&seeds, max_gap),
            })))
        });
    }

    fn sync_crosses_job(&mut self, demand: &Demand) {
        if self.nested.latest().is_none() {
            self.crosses = None;
            if self.crosses_request.take().is_some() {
                self.jobs.supersede(JobKind::Crosses);
            }
            return;
        }
        let Some(key) = self.crosses_key(demand).filter(|_| demand.crosses) else {
            return;
        };
        if self.crosses_for(demand).is_some() {
            if self.crosses_request.take().is_some() {
                self.jobs.supersede(JobKind::Crosses);
            }
            return;
        }
        if self.crosses_request.as_ref().map(Request::key) == Some(&key) {
            return;
        }
        let Some((n, smooth)) = self.drawn_nested(demand.smoothing) else {
            return;
        };
        let drawn = match smooth {
            Some(smooth) => DrawnUnion::Smoothed(Arc::clone(&smooth.union)),
            None => DrawnUnion::Measured(Arc::clone(&n.surfaces)),
        };
        self.crosses_request = Some(Request::Running(key.clone()));
        self.jobs.submit(JobKind::Crosses, move |cancel| {
            cancel.check()?;
            let union = match &drawn {
                DrawnUnion::Measured(surfaces) => surfaces.union.shown(),
                DrawnUnion::Smoothed(union) => union.shown(),
            };
            let crosses = cross_marks(union, key.spacing, key.size, CROSS_LIFT_VOXELS * key.voxel);
            Ok(JobOutput::Crosses(Box::new(CrossesOutput { key, crosses })))
        });
    }

    fn accept_crosses(&mut self, out: CrossesOutput) {
        if self.nested.latest().is_none() {
            return;
        }
        if self.crosses_request.as_ref().map(Request::key) == Some(&out.key) {
            self.crosses_request = None;
        }
        self.crosses = Some(CrossState {
            key: out.key,
            crosses: out.crosses,
        });
    }

    fn sync_smooth_jobs(&mut self, demand: &Demand) {
        for role in [Role::Wt, Role::Ko] {
            if self.smoothed_object(role).is_none() {
                self.smoothed_objects[role] = None;
            }
        }
        let nested = self.nested.latest().map(|n| Arc::clone(&n.surfaces));
        if nested
            .as_ref()
            .is_none_or(|n| self.smoothed_nested_of(n).is_none())
        {
            self.smoothed_nested = None;
        }
        if !demand.smoothing {
            return;
        }

        let missing: Vec<Arc<Prepared>> = [Role::Wt, Role::Ko]
            .into_iter()
            .filter(|&r| self.smoothed_object(r).is_none())
            .filter_map(|r| self.object(r).cloned())
            .collect();
        let want: Vec<Stamp<Prepared>> = missing.iter().map(Stamp::of).collect();
        let asked = self.smooth_objects_request.as_ref().map(Request::key) == Some(&want);
        if !missing.is_empty() && !asked {
            self.smooth_objects_request = Some(Request::Running(want));
            self.jobs.submit(JobKind::SmoothObjects, move |cancel| {
                let mut out = Vec::with_capacity(missing.len());
                for p in &missing {
                    cancel.check()?;
                    out.push(SmoothedObject {
                        object: Stamp::of(p),
                        smoothed: SmoothedMesh::of(&p.mesh),
                    });
                }
                Ok(JobOutput::SmoothedObjects(out))
            });
        }

        if let Some(surfaces) = nested.filter(|n| self.smoothed_nested_of(n).is_none()) {
            let tag = Stamp::of(&surfaces);
            let asked = self.smooth_nested_request.as_ref().map(Request::key) == Some(&tag);
            if !asked {
                self.smooth_nested_request = Some(Request::Running(tag.clone()));
                self.jobs.submit(JobKind::SmoothNested, move |cancel| {
                    let intersection = SmoothedMesh::of(&surfaces.intersection);
                    cancel.check()?;
                    let union = Arc::new(surfaces.union.smoothed());
                    Ok(JobOutput::SmoothedNested(Box::new(SmoothedNested {
                        surfaces: tag,
                        intersection,
                        union,
                    })))
                });
            }
        }
    }

    fn accept_smoothed_objects(&mut self, out: Vec<SmoothedObject>) {
        self.smooth_objects_request = None;
        for item in out {
            let role = [Role::Wt, Role::Ko]
                .into_iter()
                .find(|&r| self.object(r).is_some_and(|p| item.object.is_current(p)));
            if let Some(role) = role {
                self.smoothed_objects[role] = Some(item);
            }
        }
    }

    fn accept_smoothed_nested(&mut self, out: SmoothedNested) {
        self.smooth_nested_request = None;
        let current = self
            .nested
            .latest()
            .is_some_and(|n| out.surfaces.is_current(&n.surfaces));
        if current {
            self.smoothed_nested = Some(out);
        }
    }

    fn sync_nested_job(&mut self, demand: &Demand) {
        let want = self
            .comparisons
            .as_ref()
            .filter(|c| self.wt.is_some() && c.fit(self.active).is_some())
            .map(|c| NestedKey {
                fit: self.active,
                comparisons: Stamp::of(c),
            });
        if want != self.nested_request {
            if self.nested_request.take().is_some() {
                self.jobs.supersede(JobKind::Nested);
            }
            self.nested.clear();
            self.nested_error = None;
        }
        if want.is_some() && self.nested_request.is_none() && demand.nested {
            self.submit_nested(demand);
        }
    }

    fn rebuild_glyphs(&mut self, demand: &Demand) {
        let (Some(wt), Some(comparisons), Some(spacing), Some(max_gap)) = (
            self.wt.clone(),
            self.comparisons.clone(),
            demand.glyph_spacing,
            demand.max_gap,
        ) else {
            return;
        };
        let stamp = Stamp::of(&comparisons);
        let ready = self
            .current_nested()
            .filter(|n| n.comparisons == stamp)
            .map(|n| Arc::clone(&n.surfaces));
        let Some(surfaces) = ready else {
            let building = self.nested_request
                == Some(NestedKey {
                    fit: self.active,
                    comparisons: stamp,
                });
            if building || demand.nested {
                self.submit_nested(demand);
            }
            return;
        };
        let fit = self.active;
        let tag = Stamp::of(&surfaces);
        self.jobs.submit(JobKind::Nested, move |cancel| {
            let comparison = comparisons.fit(fit).ok_or(Cancelled)?;
            let seeds = seed_glyphs_for_fit(&wt, comparison, &surfaces, spacing);
            cancel.check()?;
            Ok(JobOutput::Glyphs(Box::new(GlyphsOutput {
                surfaces: tag,
                glyphs: Glyphs::new(seeds, spacing, max_gap),
            })))
        });
    }

    fn submit_nested(&mut self, demand: &Demand) {
        let (Some(wt), Some(comparisons), Some(spacing), Some(max_gap)) = (
            self.wt.clone(),
            self.comparisons.clone(),
            demand.glyph_spacing,
            demand.max_gap,
        ) else {
            return;
        };
        let budget = self.flow_budget;
        let fit = self.active;
        if comparisons.fit(fit).is_none() {
            return;
        }
        let stamp = Stamp::of(&comparisons);
        self.nested_request = Some(NestedKey {
            fit,
            comparisons: stamp.clone(),
        });
        self.jobs.submit(JobKind::Nested, move |cancel| {
            let comparison = comparisons.fit(fit).ok_or(Cancelled)?;
            let NestedBuild { surfaces, seeds } =
                nested_for_with_budget(&wt, comparison, spacing, budget, &|| cancel.cancelled())?;
            cancel.check()?;
            let intersection_normals = surfaces.intersection.vertex_normals();
            let glyphs = Glyphs::new(seeds, spacing, max_gap);
            Ok(JobOutput::Nested(Box::new(NestedOutput {
                fit,
                comparisons: stamp,
                surfaces,
                intersection_normals,
                glyphs,
            })))
        });
    }

    fn accept_object(&mut self, role: Role, prepared: Arc<Prepared>) {
        match role {
            Role::Wt => self.wt = Some(prepared),
            Role::Ko => self.ko = Some(prepared),
        }
        self.file_errors[role] = None;
        if role == Role::Wt {
            self.voxel = AutoOr::Auto;
        }
        self.invalidate_pair();
        if self.wt.is_some() && self.ko.is_some() {
            self.submit_align();
        }
    }

    fn invalidate_pair(&mut self) {
        self.nudges = PerFit::default();
        self.settle();
        self.voxel_error = None;
        self.grid_check = None;
        self.fits = None;
        self.comparisons = None;
        self.compare_request = None;
        self.compare_error = None;
        self.fit_note = None;
        self.jobs.supersede(JobKind::Align);
        self.jobs.supersede(JobKind::Compare);
        self.jobs.supersede(JobKind::Nested);
        self.jobs.supersede(JobKind::Strands);
        self.jobs.supersede(JobKind::SmoothNested);
        self.nested.clear();
        self.nested_request = None;
        self.nested_error = None;
        self.strands_request = None;
        self.smooth_nested_request = None;
    }

    fn submit_align(&mut self) {
        let (Some(wt), Some(ko)) = (self.wt.clone(), self.ko.clone()) else {
            return;
        };
        self.jobs.submit(JobKind::Align, move |cancel| {
            let fit = |kind| align(&wt.mesh, &wt.index, &ko.mesh, &ko.index, kind);
            let rigid = fit(FitKind::Rigid);
            cancel.check()?;
            let scaled = fit(FitKind::Scaled);
            Ok(JobOutput::Aligned(Box::new(PerFit::from([
                rigid,
                scaled,
                fit(FitKind::AsExported),
            ]))))
        });
    }

    fn sync_compare_job(&mut self) {
        let Some(key) = self.settled_compare_key() else {
            return;
        };
        if self.comparisons.as_ref().is_some_and(|c| c.key == key) {
            if self.compare_request.take().is_some() {
                self.jobs.supersede(JobKind::Compare);
                self.compare_error = None;
            }
            return;
        }
        if self.compare_request.as_ref().map(Request::key) == Some(&key) {
            return;
        }
        let (Some(wt), Some(ko)) = (self.wt.clone(), self.ko.clone()) else {
            return;
        };
        let active = self.active;
        self.compare_request = Some(Request::Running(key.clone()));
        self.jobs.submit(JobKind::Compare, move |cancel| {
            let mut results = Vec::with_capacity(FitKind::ALL.len());
            for kind in FitKind::ALL {
                cancel.check()?;
                results.push(compare_fit(&wt, &ko, &key.poses[kind], key.voxel));
            }
            cancel.check()?;
            if results.iter().all(Result::is_err) {
                let first = results.into_iter().find_map(Result::err);
                return Ok(JobOutput::Compared(Err(first.expect("every fit failed"))));
            }
            let mut results = results.into_iter();
            let fits_compared = PerFit::from_fn(|kind| {
                results.next().expect("one result per fit").map_err(|e| {
                    if kind == active {
                        describe_error(&e)
                    } else {
                        describe_inactive_fit_error(&e)
                    }
                })
            });
            let rows = metric_rows(
                &wt,
                &ko,
                PerFit::from_fn(|k| fits_compared[k].as_ref().ok().map(|c| (&key.fits[k], c))),
            );
            Ok(JobOutput::Compared(Ok(Box::new(Comparisons {
                key,
                fits: fits_compared,
                rows,
            }))))
        });
    }

    pub(super) fn active_nudged(&self) -> bool {
        is_nudged(&self.nudges[self.active])
    }
}

#[cfg(test)]
impl Chain {
    pub(super) fn stepped() -> Chain {
        Chain {
            jobs: Jobs::stepped(),
            ..Chain::default()
        }
    }

    pub(super) fn run_started(&mut self) -> bool {
        self.jobs.run_started()
    }

    pub(super) fn hold(&mut self, kind: JobKind, hold: bool) {
        self.jobs.hold(kind, hold);
    }

    pub(super) fn panic_next(&mut self, kind: JobKind) {
        self.jobs.panic_next(kind);
    }

    pub(super) fn set_flow_budget(&mut self, cells: usize) {
        self.flow_budget = cells;
    }

    pub(super) fn set_debounce(&mut self, delay: std::time::Duration) {
        self.recompare.set_delay(delay);
        self.glyph_debounce.set_delay(delay);
    }

    pub(super) fn running(&self, kind: JobKind) -> usize {
        self.jobs.running(kind)
    }

    pub(super) fn supersede(&mut self, kind: JobKind) {
        self.jobs.supersede(kind);
    }
}
