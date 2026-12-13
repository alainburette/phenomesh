use crate::mesh::Mesh;
use crate::sample::sample_surface;
use crate::spatial::MeshIndex;
use glam::{DMat3, DMat4, DVec3, Mat4, Vec3};
use glamx::{DSvd3, DSymmetricEigen3};
use rayon::prelude::*;

const SCREEN_SAMPLES_PER_SIDE: usize = 2_000;
const SCREEN_ITERS_PER_CANDIDATE: u32 = 30;
const FINAL_SAMPLES_PER_SIDE: usize = 20_000;
const AUTO_MAX_ITERS: u32 = 100;
pub const REFINE_MAX_ITERS: u32 = 400;
pub const SCALED_TRIM: f64 = 0.10;
const REL_RMS_TOL: f64 = 1e-6;

const KO_SEED: u64 = 0x4B4F;
const WT_SEED: u64 = 0x5754;

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitKind {
    Rigid,
    Scaled,
    AsExported,
}

impl FitKind {
    pub const ALL: [FitKind; 3] = [FitKind::Rigid, FitKind::Scaled, FitKind::AsExported];

    pub fn label(self) -> &'static str {
        match self {
            FitKind::Rigid => "Rigid",
            FitKind::Scaled => "Scaled",
            FitKind::AsExported => "As exported",
        }
    }

    fn index(self) -> usize {
        match self {
            FitKind::Rigid => 0,
            FitKind::Scaled => 1,
            FitKind::AsExported => 2,
        }
    }

    pub fn csv_name(self) -> &'static str {
        match self {
            FitKind::Rigid => "rigid",
            FitKind::Scaled => "scaled",
            FitKind::AsExported => "as_exported",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PerFit<T>([T; 3]);

impl<T> PerFit<T> {
    pub fn from_fn(f: impl FnMut(FitKind) -> T) -> Self {
        PerFit(FitKind::ALL.map(f))
    }

    pub fn map<U>(self, f: impl FnMut(T) -> U) -> PerFit<U> {
        PerFit(self.0.map(f))
    }
}

impl<T> From<[T; 3]> for PerFit<T> {
    fn from(in_fit_order: [T; 3]) -> Self {
        PerFit(in_fit_order)
    }
}

impl<T> std::ops::Index<FitKind> for PerFit<T> {
    type Output = T;

    fn index(&self, kind: FitKind) -> &T {
        &self.0[kind.index()]
    }
}

impl<T> std::ops::IndexMut<FitKind> for PerFit<T> {
    fn index_mut(&mut self, kind: FitKind) -> &mut T {
        &mut self.0[kind.index()]
    }
}

impl<T> IntoIterator for PerFit<T> {
    type Item = T;
    type IntoIter = std::array::IntoIter<T, 3>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a, T> IntoIterator for &'a PerFit<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Similarity {
    pub rotation: DMat3,
    pub translation: DVec3,
    pub scale: f64,
}

impl Similarity {
    pub const IDENTITY: Similarity = Similarity {
        rotation: DMat3::IDENTITY,
        translation: DVec3::ZERO,
        scale: 1.0,
    };

    pub fn from_axis_angle(
        axis: DVec3,
        angle_rad: f64,
        translation: DVec3,
        scale: f64,
    ) -> Similarity {
        Similarity {
            rotation: DMat3::from_axis_angle(axis.normalize(), angle_rad),
            translation,
            scale,
        }
    }

    pub fn apply(&self, p: Vec3) -> Vec3 {
        self.apply_f64(p.as_dvec3()).as_vec3()
    }

    pub fn apply_f64(&self, p: DVec3) -> DVec3 {
        self.scale * (self.rotation * p) + self.translation
    }

    pub fn then(&self, next: &Similarity) -> Similarity {
        Similarity {
            rotation: next.rotation * self.rotation,
            translation: next.scale * (next.rotation * self.translation) + next.translation,
            scale: self.scale * next.scale,
        }
    }

    pub fn inverse(&self) -> Similarity {
        let rt = self.rotation.transpose();
        let inv_scale = 1.0 / self.scale;
        Similarity {
            rotation: rt,
            translation: -inv_scale * (rt * self.translation),
            scale: inv_scale,
        }
    }

    pub fn to_mat4(&self) -> Mat4 {
        let m = self.rotation * self.scale;
        DMat4::from_cols(
            m.x_axis.extend(0.0),
            m.y_axis.extend(0.0),
            m.z_axis.extend(0.0),
            self.translation.extend(1.0),
        )
        .as_mat4()
    }

    pub fn rotation_angle_deg(&self) -> f64 {
        let r = &self.rotation;
        let trace = r.x_axis.x + r.y_axis.y + r.z_axis.z;
        ((trace - 1.0) / 2.0).clamp(-1.0, 1.0).acos().to_degrees()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Nudge {
    pub rot_deg: [f32; 3],
    pub shift: [f32; 3],
}

impl Nudge {
    fn to_similarity(self, pivot: DVec3) -> Similarity {
        let [x, y, z] = self.rot_deg.map(|d| f64::from(d).to_radians());
        let rotation =
            DMat3::from_rotation_z(z) * DMat3::from_rotation_y(y) * DMat3::from_rotation_x(x);
        let shift = DVec3::from_array(self.shift.map(f64::from));
        Similarity {
            rotation,
            translation: pivot - rotation * pivot + shift,
            scale: 1.0,
        }
    }
}

pub fn total_pose(auto: &Similarity, nudge: &Nudge, ko_centroid: DVec3) -> Similarity {
    if *nudge == Nudge::default() {
        return *auto;
    }
    let pivot = auto.apply_f64(ko_centroid);
    auto.then(&nudge.to_similarity(pivot))
}

fn outer(a: DVec3, b: DVec3) -> DMat3 {
    DMat3::from_cols(a * b.x, a * b.y, a * b.z)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrincipalAxes {
    pub centroid: DVec3,
    pub axes: DMat3,
    pub std_dev: DVec3,
}

impl PrincipalAxes {
    pub fn longest(&self) -> DVec3 {
        self.axes.x_axis
    }
}

pub fn principal_axes(mesh: &Mesh) -> PrincipalAxes {
    let weights = mesh.vertex_areas();
    let total: f64 = weights.iter().map(|&w| f64::from(w)).sum();
    if !(total > 0.0 && total.is_finite()) {
        return PrincipalAxes {
            centroid: DVec3::ZERO,
            axes: DMat3::IDENTITY,
            std_dev: DVec3::ZERO,
        };
    }
    let weighted = || {
        mesh.positions
            .iter()
            .zip(&weights)
            .map(|(p, &w)| (p.as_dvec3(), f64::from(w)))
    };
    let centroid = weighted().map(|(p, w)| p * w).sum::<DVec3>() / total;
    let mut cov = DMat3::ZERO;
    for (p, w) in weighted() {
        let d = p - centroid;
        cov += outer(d, d) * w;
    }
    let eigen = DSymmetricEigen3::new(cov * (1.0 / total)).reverse();
    let mut axes = eigen.eigenvectors;
    if axes.determinant() < 0.0 {
        axes.z_axis = -axes.z_axis;
    }
    let sd = eigen.eigenvalues.max(DVec3::ZERO);
    PrincipalAxes {
        centroid,
        axes,
        std_dev: DVec3::new(sd.x.sqrt(), sd.y.sqrt(), sd.z.sqrt()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartCandidate {
    AsImaged,
    PrincipalAxes(u8),
    Refined,
    AsExported,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AlignResult {
    pub kind: FitKind,
    pub pose: Similarity,
    pub icp_rms: Option<f64>,
    pub candidate: StartCandidate,
    pub refine_iterations: u32,
}

pub fn kabsch(src: &[DVec3], dst: &[DVec3]) -> Similarity {
    fit_similarity(src, dst, false)
}

pub fn umeyama(src: &[DVec3], dst: &[DVec3]) -> Similarity {
    fit_similarity(src, dst, true)
}

fn fit_similarity(src: &[DVec3], dst: &[DVec3], with_scale: bool) -> Similarity {
    debug_assert_eq!(src.len(), dst.len());
    let n = src.len().min(dst.len());
    if n == 0 {
        return Similarity::IDENTITY;
    }
    let (src, dst) = (&src[..n], &dst[..n]);
    let mean_src = src.iter().sum::<DVec3>() / n as f64;
    let mean_dst = dst.iter().sum::<DVec3>() / n as f64;
    let mut cross_covariance = DMat3::ZERO;
    let mut src_spread = 0.0;
    for (&s, &d) in src.iter().zip(dst) {
        let (a, b) = (s - mean_src, d - mean_dst);
        cross_covariance += outer(b, a);
        src_spread += a.length_squared();
    }
    let svd = DSvd3::from_matrix(cross_covariance);
    let reflect = if (svd.u * svd.vt).determinant() < 0.0 {
        -1.0
    } else {
        1.0
    };
    let rotation = svd.u * DMat3::from_diagonal(DVec3::new(1.0, 1.0, reflect)) * svd.vt;
    let scale = if with_scale {
        let s = (svd.s.x + svd.s.y + reflect * svd.s.z) / src_spread;
        if s > 0.0 && s.is_finite() {
            s
        } else {
            1.0
        }
    } else {
        1.0
    };
    Similarity {
        rotation,
        translation: mean_dst - scale * (rotation * mean_src),
        scale,
    }
}

struct Pair {
    src: DVec3,
    dst: DVec3,
    dist2: f64,
}

fn correspondences(
    pose: &Similarity,
    wt_idx: &MeshIndex,
    ko_idx: &MeshIndex,
    ko_samples: &[Vec3],
    wt_samples: &[Vec3],
) -> Vec<Pair> {
    let inverse = pose.inverse();
    let pair = |src: DVec3, dst: DVec3| Pair {
        src,
        dst,
        dist2: (pose.apply_f64(src) - dst).length_squared(),
    };
    let ko_to_wt = ko_samples
        .par_iter()
        .map(|&q| pair(q.as_dvec3(), wt_idx.closest(pose.apply(q)).point.as_dvec3()));
    let wt_to_ko = wt_samples.par_iter().map(|&p| {
        pair(
            ko_idx.closest(inverse.apply(p)).point.as_dvec3(),
            p.as_dvec3(),
        )
    });
    ko_to_wt.chain(wt_to_ko).collect()
}

#[derive(Clone, Copy)]
enum IcpKind {
    Rigid,
    Scaled,
}

impl IcpKind {
    fn of(kind: FitKind) -> Option<IcpKind> {
        match kind {
            FitKind::Rigid => Some(IcpKind::Rigid),
            FitKind::Scaled => Some(IcpKind::Scaled),
            FitKind::AsExported => None,
        }
    }

    fn trim_fraction(self) -> f64 {
        match self {
            IcpKind::Rigid => 0.0,
            IcpKind::Scaled => SCALED_TRIM,
        }
    }

    fn solve(self, pairs: &[Pair]) -> Similarity {
        let (src, dst): (Vec<DVec3>, Vec<DVec3>) = pairs.iter().map(|p| (p.src, p.dst)).unzip();
        match self {
            IcpKind::Rigid => kabsch(&src, &dst),
            IcpKind::Scaled => umeyama(&src, &dst),
        }
    }
}

fn trim_farthest(pairs: &mut Vec<Pair>, fraction: f64) -> Option<f64> {
    let keep = pairs.len() - (pairs.len() as f64 * fraction).floor() as usize;
    if keep == 0 {
        return None;
    }
    if keep < pairs.len() {
        pairs.select_nth_unstable_by(keep - 1, |a, b| a.dist2.total_cmp(&b.dist2));
        pairs.truncate(keep);
    }
    let rms = (pairs.iter().map(|p| p.dist2).sum::<f64>() / keep as f64).sqrt();
    (!rms.is_nan()).then_some(rms)
}

#[derive(Clone, Copy)]
struct Fit {
    pose: Similarity,
    rms: Option<f64>,
    iterations: u32,
}

impl Fit {
    fn result(self, kind: FitKind, candidate: StartCandidate) -> AlignResult {
        AlignResult {
            kind,
            pose: self.pose,
            icp_rms: self.rms,
            candidate,
            refine_iterations: self.iterations,
        }
    }
}

struct Icp<'a> {
    kind: IcpKind,
    wt_idx: &'a MeshIndex,
    ko_idx: &'a MeshIndex,
    ko_samples: Vec<Vec3>,
    wt_samples: Vec<Vec3>,
}

impl<'a> Icp<'a> {
    fn new(
        kind: IcpKind,
        wt: &Mesh,
        wt_idx: &'a MeshIndex,
        ko: &Mesh,
        ko_idx: &'a MeshIndex,
        samples_per_side: usize,
    ) -> Icp<'a> {
        Icp {
            kind,
            wt_idx,
            ko_idx,
            ko_samples: sample_surface(ko, samples_per_side, KO_SEED),
            wt_samples: sample_surface(wt, samples_per_side, WT_SEED),
        }
    }

    fn run(&self, start: Similarity, max_iters: u32) -> Fit {
        let mut pose = start;
        let mut best = Fit {
            pose: start,
            rms: None,
            iterations: 0,
        };
        let mut previous: Option<f64> = None;
        for iteration in 0..=max_iters {
            let mut pairs = correspondences(
                &pose,
                self.wt_idx,
                self.ko_idx,
                &self.ko_samples,
                &self.wt_samples,
            );
            let Some(rms) = trim_farthest(&mut pairs, self.kind.trim_fraction()) else {
                break;
            };
            if best.rms.is_none_or(|best_rms| rms < best_rms) {
                best.pose = pose;
                best.rms = Some(rms);
            }
            let converged = previous.is_some_and(|prev| (prev - rms).abs() <= REL_RMS_TOL * rms);
            if converged || iteration == max_iters {
                break;
            }
            previous = Some(rms);
            pose = self.kind.solve(&pairs);
            best.iterations = iteration + 1;
        }
        best
    }
}

fn center(mesh: &Mesh) -> DVec3 {
    if mesh.signed_volume() != 0.0 {
        mesh.volume_centroid()
    } else {
        principal_axes(mesh).centroid
    }
}

fn volume_scale(wt: &Mesh, ko: &Mesh) -> f64 {
    let ratio = wt.signed_volume().abs() / ko.signed_volume().abs();
    if ratio > 0.0 && ratio.is_finite() {
        ratio.cbrt()
    } else {
        1.0
    }
}

fn centered(rotation: DMat3, scale: f64, wt_center: DVec3, ko_center: DVec3) -> Similarity {
    Similarity {
        rotation,
        translation: wt_center - scale * (rotation * ko_center),
        scale,
    }
}

const PROPER_AXIS_FLIPS: [DVec3; 4] = [
    DVec3::new(1.0, 1.0, 1.0),
    DVec3::new(1.0, -1.0, -1.0),
    DVec3::new(-1.0, 1.0, -1.0),
    DVec3::new(-1.0, -1.0, 1.0),
];

fn start_candidates(
    wt: &Mesh,
    ko: &Mesh,
    wt_center: DVec3,
    ko_center: DVec3,
    scale: f64,
) -> Vec<(StartCandidate, Similarity)> {
    let wt_axes = principal_axes(wt).axes;
    let ko_axes = principal_axes(ko).axes;
    std::iter::once((StartCandidate::AsImaged, DMat3::IDENTITY))
        .chain(PROPER_AXIS_FLIPS.iter().zip(1..).map(|(&flip, n)| {
            (
                StartCandidate::PrincipalAxes(n),
                wt_axes * DMat3::from_diagonal(flip) * ko_axes.transpose(),
            )
        }))
        .map(|(candidate, rotation)| (candidate, centered(rotation, scale, wt_center, ko_center)))
        .collect()
}

fn screen_starts(
    screen: &Icp,
    starts: Vec<(StartCandidate, Similarity)>,
) -> (StartCandidate, Similarity) {
    let screened: Vec<(StartCandidate, Fit)> = starts
        .into_par_iter()
        .map(|(candidate, c)| (candidate, screen.run(c, SCREEN_ITERS_PER_CANDIDATE)))
        .collect();
    let rank = |f: &Fit| f.rms.unwrap_or(f64::INFINITY);
    let (candidate, best) = screened
        .iter()
        .min_by(|a, b| rank(&a.1).total_cmp(&rank(&b.1)))
        .expect("there is always at least one candidate");
    (*candidate, best.pose)
}

impl AlignResult {
    const AS_EXPORTED: AlignResult = AlignResult {
        kind: FitKind::AsExported,
        pose: Similarity::IDENTITY,
        icp_rms: None,
        candidate: StartCandidate::AsExported,
        refine_iterations: 0,
    };
}

pub fn align(
    wt: &Mesh,
    wt_idx: &MeshIndex,
    ko: &Mesh,
    ko_idx: &MeshIndex,
    kind: FitKind,
) -> AlignResult {
    let Some(icp_kind) = IcpKind::of(kind) else {
        return AlignResult::AS_EXPORTED;
    };
    let (wt_center, ko_center) = (center(wt), center(ko));
    let shape_only = Icp::new(
        IcpKind::Scaled,
        wt,
        wt_idx,
        ko,
        ko_idx,
        SCREEN_SAMPLES_PER_SIDE,
    );
    let starts = start_candidates(wt, ko, wt_center, ko_center, volume_scale(wt, ko));
    let (winner, winner_pose) = screen_starts(&shape_only, starts);
    let start = match icp_kind {
        IcpKind::Rigid => centered(winner_pose.rotation, 1.0, wt_center, ko_center),
        IcpKind::Scaled => winner_pose,
    };
    Icp::new(icp_kind, wt, wt_idx, ko, ko_idx, FINAL_SAMPLES_PER_SIDE)
        .run(start, AUTO_MAX_ITERS)
        .result(kind, winner)
}

pub fn refine(
    wt: &Mesh,
    wt_idx: &MeshIndex,
    ko: &Mesh,
    ko_idx: &MeshIndex,
    kind: FitKind,
    from: Similarity,
) -> AlignResult {
    let Some(icp_kind) = IcpKind::of(kind) else {
        return AlignResult::AS_EXPORTED;
    };
    let start = match icp_kind {
        IcpKind::Rigid => Similarity { scale: 1.0, ..from },
        IcpKind::Scaled => from,
    };
    Icp::new(icp_kind, wt, wt_idx, ko, ko_idx, FINAL_SAMPLES_PER_SIDE)
        .run(start, REFINE_MAX_ITERS)
        .result(kind, StartCandidate::Refined)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repair::repair;
    use crate::stl::read_stl;
    use crate::test_support::{boxy, example_stl, lumpy};
    use std::time::Instant;

    fn angle_between(a: &Similarity, b: &Similarity) -> f64 {
        a.then(&b.inverse()).rotation_angle_deg()
    }

    fn truth() -> Similarity {
        Similarity::from_axis_angle(
            DVec3::new(1.0, 2.0, 3.0),
            25f64.to_radians(),
            DVec3::new(100.0, -50.0, 30.0),
            1.0,
        )
    }

    fn random_points(n: usize, seed: u64) -> Vec<DVec3> {
        let mut state = seed;
        let mut next = move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 11) as f64 / (1u64 << 53) as f64 * 100.0 - 50.0
        };
        (0..n).map(|_| DVec3::new(next(), next(), next())).collect()
    }

    fn indexed(m: &Mesh) -> MeshIndex {
        MeshIndex::new(m).unwrap()
    }

    #[test]
    fn fit_kind_labels() {
        assert_eq!(FitKind::Rigid.label(), "Rigid");
        assert_eq!(FitKind::Scaled.label(), "Scaled");
        assert_eq!(FitKind::AsExported.label(), "As exported");
    }

    #[test]
    fn fit_kinds_have_stable_indices_and_names() {
        assert_eq!(
            FitKind::ALL.map(|k| (k.index(), k.label(), k.csv_name())),
            [
                (0, "Rigid", "rigid"),
                (1, "Scaled", "scaled"),
                (2, "As exported", "as_exported")
            ]
        );
    }

    #[test]
    fn as_exported_is_identity_without_icp() {
        let wt = lumpy(Vec3::ZERO);
        let moved = truth().inverse();
        let mut ko = lumpy(Vec3::ZERO);
        for p in &mut ko.positions {
            *p = moved.apply(*p);
        }
        let (wt_idx, ko_idx) = (indexed(&wt), indexed(&ko));
        for r in [
            align(&wt, &wt_idx, &ko, &ko_idx, FitKind::AsExported),
            refine(&wt, &wt_idx, &ko, &ko_idx, FitKind::AsExported, truth()),
        ] {
            assert_eq!(r.kind, FitKind::AsExported);
            assert_eq!(r.pose, Similarity::IDENTITY);
            assert_eq!(r.refine_iterations, 0);
            assert_eq!(r.icp_rms, None);
            assert_eq!(r.candidate, StartCandidate::AsExported);
        }
    }

    #[test]
    fn similarity_then_inverse_and_mat4_agree() {
        let a = truth();
        let b = Similarity::from_axis_angle(
            DVec3::new(-2.0, 0.5, 1.0),
            70f64.to_radians(),
            DVec3::new(-3.0, 8.0, 1.0),
            1.5,
        );
        let p = DVec3::new(3.0, -4.0, 5.0);
        let ab = a.then(&b);
        assert!((ab.apply_f64(p) - b.apply_f64(a.apply_f64(p))).length() < 1e-9);
        assert!((ab.scale - 1.5).abs() < 1e-15);
        assert!((b.inverse().apply_f64(b.apply_f64(p)) - p).length() < 1e-9);
        assert!((b.apply_f64(b.inverse().apply_f64(p)) - p).length() < 1e-9);
        assert!(angle_between(&b, &b) < 1e-6);
        assert!((angle_between(&b, &Similarity::IDENTITY) - 70.0).abs() < 1e-9);
        let pf = p.as_vec3();
        let expected = b.apply_f64(p).as_vec3();
        assert!((b.apply(pf) - expected).length() < 1e-4);
        assert!((b.to_mat4().transform_point3(pf) - expected).length() < 1e-4);
        assert_eq!(Similarity::IDENTITY.apply(pf), pf);
    }

    #[test]
    fn kabsch_recovers_a_known_rotation() {
        let t = truth();
        let src = random_points(50, 1);
        let dst: Vec<DVec3> = src.iter().map(|&p| t.apply_f64(p)).collect();
        let r = kabsch(&src, &dst);
        let angle_error = angle_between(&r, &t);
        let translation_error = (r.translation - t.translation).length();
        assert!(angle_error < 1e-6, "angle error {angle_error}°");
        assert!(
            translation_error < 1e-6,
            "translation error {translation_error}"
        );
        assert_eq!(r.scale, 1.0);
    }

    #[test]
    fn kabsch_never_returns_a_reflection() {
        let src = random_points(50, 2);
        let dst: Vec<DVec3> = src.iter().map(|p| DVec3::new(-p.x, p.y, p.z)).collect();
        let r = kabsch(&src, &dst);
        let det = r.rotation.determinant();
        assert!(det > 0.0, "det {det}");
        assert!((det - 1.0).abs() < 1e-9, "det {det}");
    }

    #[test]
    fn umeyama_recovers_scale() {
        let t = Similarity {
            scale: 1.2,
            ..truth()
        };
        let src = random_points(50, 3);
        let dst: Vec<DVec3> = src.iter().map(|&p| t.apply_f64(p)).collect();
        let r = umeyama(&src, &dst);
        assert!((r.scale - 1.2).abs() < 1e-9, "scale {}", r.scale);
        assert!(angle_between(&r, &t) < 1e-6);
        assert!((r.translation - t.translation).length() < 1e-6);
    }

    #[test]
    fn principal_axes_of_a_box_are_its_edges_in_descending_order() {
        let m = boxy(Vec3::new(-3.0, -1.0, 4.0), Vec3::new(1.0, 5.0, 5.0), 0.25);
        let PrincipalAxes {
            centroid,
            axes,
            std_dev: sd,
        } = principal_axes(&m);
        assert!((centroid - DVec3::new(-1.0, 2.0, 4.5)).length() < 1e-3);
        assert!(sd.x > sd.y && sd.y > sd.z, "sd {sd}");
        assert!(axes.col(0).dot(DVec3::Y).abs() > 0.999);
        assert!(axes.col(1).dot(DVec3::X).abs() > 0.999);
        assert!(axes.col(2).dot(DVec3::Z).abs() > 0.999);
        assert!(
            (axes.determinant() - 1.0).abs() < 1e-9,
            "right-handed frame"
        );
    }

    #[test]
    fn rigid_fit_recovers_a_moved_lumpy_shape() {
        let wt = lumpy(Vec3::ZERO);
        let truth = truth();
        let ko = wt.map_positions(|p| truth.inverse().apply(p));
        let r = align(&wt, &indexed(&wt), &ko, &indexed(&ko), FitKind::Rigid);
        let angle_error = angle_between(&r.pose, &truth);
        let translation_error = (r.pose.translation - truth.translation).length();
        assert!(angle_error < 0.5, "angle error {angle_error}°");
        assert!(
            translation_error < 1.0,
            "translation error {translation_error}"
        );
        assert_eq!(r.pose.scale, 1.0);
        assert_eq!(r.kind, FitKind::Rigid);
        assert!(matches!(
            r.candidate,
            StartCandidate::AsImaged | StartCandidate::PrincipalAxes(_)
        ));
        assert!(
            r.icp_rms.is_some_and(|rms| rms < 0.1),
            "rms {:?}",
            r.icp_rms
        );
    }

    #[test]
    fn rigid_fit_never_scales_and_scaled_fit_recovers_scale() {
        let wt = lumpy(Vec3::ZERO);
        let rot = DMat3::from_rotation_z(40f64.to_radians());
        let ko = wt.map_positions(|p| (rot * p.as_dvec3() / 1.2).as_vec3());
        let truth = Similarity {
            rotation: rot.transpose(),
            translation: DVec3::ZERO,
            scale: 1.2,
        };
        let (wt_idx, ko_idx) = (indexed(&wt), indexed(&ko));
        let rigid = align(&wt, &wt_idx, &ko, &ko_idx, FitKind::Rigid);
        assert_eq!(rigid.pose.scale, 1.0);
        assert_eq!(rigid.kind, FitKind::Rigid);
        let scaled = align(&wt, &wt_idx, &ko, &ko_idx, FitKind::Scaled);
        assert!(
            (scaled.pose.scale - 1.2).abs() < 0.006,
            "scale {}",
            scaled.pose.scale
        );
        assert_eq!(scaled.kind, FitKind::Scaled);
        let angle_error = angle_between(&scaled.pose, &truth);
        assert!(angle_error < 0.5, "angle error {angle_error}°");
    }

    #[test]
    fn size_difference_cannot_flip_the_rigid_orientation() {
        let wt = lumpy(Vec3::ZERO);
        let rot = DMat3::from_rotation_z(40f64.to_radians());
        let ko = wt.map_positions(|p| (rot * p.as_dvec3() / 1.2).as_vec3());
        let rotation_only = |rotation: DMat3| Similarity {
            rotation,
            ..Similarity::IDENTITY
        };
        let truth_rotation = rotation_only(rot.transpose());
        let rigid = align(&wt, &indexed(&wt), &ko, &indexed(&ko), FitKind::Rigid);
        let angle_error = angle_between(&rotation_only(rigid.pose.rotation), &truth_rotation);
        assert!(angle_error < 2.0, "angle error {angle_error}°");
        assert_eq!(rigid.pose.scale, 1.0);
    }

    #[test]
    fn refining_from_a_nudged_pose_returns_to_the_fit() {
        let wt = lumpy(Vec3::ZERO);
        let truth = truth();
        let ko = wt.map_positions(|p| truth.inverse().apply(p));
        let (wt_idx, ko_idx) = (indexed(&wt), indexed(&ko));
        let nudge = Nudge {
            rot_deg: [1.5, -1.0, 2.0],
            shift: [2.0, -1.0, 1.5],
        };
        let pivot = truth.apply_f64(ko.volume_centroid());
        let start = truth.then(&nudge.to_similarity(pivot));
        let start_error = angle_between(&start, &truth);
        assert!(start_error > 2.0, "start error {start_error}°");
        let r = refine(&wt, &wt_idx, &ko, &ko_idx, FitKind::Rigid, start);
        let angle_error = angle_between(&r.pose, &truth);
        let translation_error = (r.pose.translation - truth.translation).length();
        assert!(
            angle_error < 0.5 && angle_error < start_error / 5.0,
            "angle error {angle_error}°"
        );
        assert!(
            translation_error < 1.0,
            "translation error {translation_error}"
        );
        assert_eq!(r.pose.scale, 1.0);
        assert_eq!(r.candidate, StartCandidate::Refined);
    }

    #[test]
    fn rigid_refinement_drops_start_scale() {
        let wt = lumpy(Vec3::ZERO);
        let truth = truth();
        let ko = wt.map_positions(|p| truth.inverse().apply(p));
        let scaled_start = Similarity {
            scale: 1.3,
            ..truth
        };
        let r = refine(
            &wt,
            &indexed(&wt),
            &ko,
            &indexed(&ko),
            FitKind::Rigid,
            scaled_start,
        );
        assert_eq!(r.pose.scale, 1.0);
    }

    const NUDGE_PIVOT: DVec3 = DVec3::new(10.0, 20.0, 30.0);

    fn close(a: DVec3, b: DVec3) -> bool {
        (a - b).length() < 1e-9
    }

    #[test]
    fn nudge_rotates_about_the_pivot() {
        let pivot = NUDGE_PIVOT;
        let n = Nudge {
            rot_deg: [0.0, 0.0, 90.0],
            shift: [0.0; 3],
        };
        let s = n.to_similarity(pivot);
        assert!(close(s.apply_f64(pivot), pivot));
        assert!(close(s.apply_f64(pivot + DVec3::X), pivot + DVec3::Y));
        assert!((s.apply(pivot.as_vec3()) - pivot.as_vec3()).length() < 1e-5);
        assert_eq!(Nudge::default().to_similarity(pivot), Similarity::IDENTITY);
    }

    #[test]
    fn nudge_applies_x_before_z() {
        let pivot = NUDGE_PIVOT;
        let xz = Nudge {
            rot_deg: [90.0, 0.0, 90.0],
            shift: [0.0; 3],
        };
        assert!(close(
            xz.to_similarity(pivot).apply_f64(pivot + DVec3::Y),
            pivot + DVec3::Z
        ));
    }

    #[test]
    fn nudge_shift_is_last_and_unrotated() {
        let pivot = NUDGE_PIVOT;
        let moved = Nudge {
            rot_deg: [0.0, 0.0, 90.0],
            shift: [1.0, 2.0, 3.0],
        };
        let shifted = moved.to_similarity(pivot);
        assert!(close(
            shifted.apply_f64(pivot),
            pivot + DVec3::new(1.0, 2.0, 3.0)
        ));
        assert_eq!(shifted.scale, 1.0);
    }

    #[test]
    #[ignore = "needs the example STL; run scripts/run-example-tests.sh"]
    fn example_self_alignment() {
        let path = example_stl().expect("example STL not found");
        let (wt, _) = repair(&read_stl(&path).unwrap());
        let truth = truth();
        let ko = wt.map_positions(|p| truth.inverse().apply(p));
        let (wt_idx, ko_idx) = (indexed(&wt), indexed(&ko));
        let start = Instant::now();
        let r = align(&wt, &wt_idx, &ko, &ko_idx, FitKind::Rigid);
        let elapsed = start.elapsed();
        let angle_error = angle_between(&r.pose, &truth);
        let translation_error = (r.pose.translation - truth.translation).length();
        eprintln!(
            "example_self_alignment: {elapsed:?}, angle error {angle_error:.3e}°, \
             translation error {translation_error:.3e}, rms {:.3e}, candidate {:?}, iterations {}",
            r.icp_rms.expect("a rigid fit has an rms"),
            r.candidate,
            r.refine_iterations
        );
        assert!(angle_error < 0.5, "angle error {angle_error}°");
        assert!(
            translation_error < 1.0,
            "translation error {translation_error}"
        );
        assert_eq!(r.pose.scale, 1.0);
        assert!(
            elapsed.as_secs_f64() < 5.0,
            "align took {elapsed:?}, expected < 5 s"
        );
    }

    #[test]
    #[ignore = "needs the example STL; run scripts/run-example-tests.sh"]
    fn example_vs_scaled_copies() {
        const SCALED_MAX_SCALE_ERROR: f64 = 1e-3;
        const SCALED_MAX_ANGLE_DEG: f64 = 0.5;
        const RIGID_ON_RESIZED_COPY_MAX_ANGLE_DEG: f64 = 10.0;
        const RIGID_ON_RESIZED_COPY_MAX_CENTROID_OFFSET: f64 = 300.0;
        let path = example_stl().expect("example STL not found");
        let (wt, _) = repair(&read_stl(&path).unwrap());
        let wt_idx = indexed(&wt);
        for s in [1.15, 0.87] {
            let truth = Similarity {
                scale: s,
                ..truth()
            };
            let ko = wt.map_positions(|p| truth.inverse().apply(p));
            let ko_idx = indexed(&ko);
            let scaled = align(&wt, &wt_idx, &ko, &ko_idx, FitKind::Scaled);
            let rigid = align(&wt, &wt_idx, &ko, &ko_idx, FitKind::Rigid);
            let scale_error = (scaled.pose.scale - s).abs();
            let scaled_angle = angle_between(&scaled.pose, &truth);
            let scaled_offset = crate::compare::centroid_offset(&wt, &ko, &scaled.pose);
            let rigid_angle = angle_between(&rigid.pose, &truth);
            let rigid_offset = crate::compare::centroid_offset(&wt, &ko, &rigid.pose);
            eprintln!(
                "example ×1/{s}: Scaled scale {:.6} (error {scale_error:.2e}), rotation error \
                 {scaled_angle:.4}°, centroid offset {scaled_offset:.3}; Rigid rotation error \
                 {rigid_angle:.3}°, centroid offset {rigid_offset:.1}",
                scaled.pose.scale
            );
            assert!(
                scale_error < SCALED_MAX_SCALE_ERROR,
                "×1/{s}: scale {}",
                scaled.pose.scale
            );
            assert!(
                scaled_angle < SCALED_MAX_ANGLE_DEG,
                "×1/{s}: Scaled rotation error {scaled_angle}°"
            );
            assert_eq!(rigid.pose.scale, 1.0);
            assert!(
                rigid_angle.is_finite() && rigid_angle < RIGID_ON_RESIZED_COPY_MAX_ANGLE_DEG,
                "×1/{s}: Rigid rotation error {rigid_angle}°"
            );
            assert!(
                rigid_offset.is_finite()
                    && rigid_offset < RIGID_ON_RESIZED_COPY_MAX_CENTROID_OFFSET,
                "×1/{s}: Rigid centroid offset {rigid_offset}"
            );
        }
    }
}
