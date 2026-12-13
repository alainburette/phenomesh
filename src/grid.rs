use crate::mesh::Mesh;
use glam::{DVec3, Vec3};
use rayon::prelude::*;
use std::fmt;

pub const MAX_GRID_CELLS: u64 = 2_000_000_000;

pub const MAX_GRID_COLUMNS: u64 = 50_000_000;

const PADDING_CELLS: f64 = 2.0;

const COLUMN_RAY_OFFSET_VOXELS: (f64, f64) = (0.000_37, 0.000_61);

fn column_ray_offset(vox: f64) -> (f64, f64) {
    (
        COLUMN_RAY_OFFSET_VOXELS.0 * vox,
        COLUMN_RAY_OFFSET_VOXELS.1 * vox,
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridSpec {
    pub origin: Vec3,
    pub voxel: f32,
    pub dims: [u32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GridError {
    TooLarge { cells: u64, min_voxel: f32 },
    InvalidVoxel { min_voxel: f32 },
    Empty,
}

impl fmt::Display for GridError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GridError::InvalidVoxel { min_voxel } => write!(
                f,
                "Invalid voxel size; use a voxel size of at least {min_voxel}"
            ),
            GridError::TooLarge { cells, min_voxel } => write!(
                f,
                "Grid would have {cells} cells; use a voxel size of at least {min_voxel}"
            ),
            GridError::Empty => write!(f, "Cannot build a grid: the bounds are empty"),
        }
    }
}

impl std::error::Error for GridError {}

fn padded_counts(extent: [f64; 3], voxel: f64) -> (f64, f64) {
    let n = extent.map(|e| (e / voxel).ceil() + 2.0 * PADDING_CELLS);
    (n[0] * n[1] * n[2], n[0] * n[1])
}

fn within_budget(cells: f64, columns: f64) -> bool {
    cells <= MAX_GRID_CELLS as f64 && columns <= MAX_GRID_COLUMNS as f64
}

fn min_voxel_for(extent: [f64; 3]) -> f32 {
    let fits = |v: f64| {
        let (cells, columns) = padded_counts(extent, v);
        within_budget(cells, columns)
    };
    let coarsest_voxel = extent.iter().copied().fold(1.0f64, f64::max);
    let mut hi = coarsest_voxel;
    let mut lo = f64::from(f32::MIN_POSITIVE);
    if fits(lo) {
        return f32::MIN_POSITIVE;
    }
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if fits(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let mut v = hi as f32;
    while !fits(f64::from(v)) {
        v = v.next_up();
    }
    v
}

impl GridSpec {
    pub fn covering(a: (Vec3, Vec3), b: (Vec3, Vec3), voxel: f32) -> Result<GridSpec, GridError> {
        let (lo, hi) = (a.0.min(b.0), a.1.max(b.1));
        if ![a.0, a.1, b.0, b.1].iter().all(|p| p.is_finite()) || lo.cmpgt(hi).any() {
            return Err(GridError::Empty);
        }
        let extent = [0, 1, 2].map(|a| f64::from(hi[a]) - f64::from(lo[a]));
        if !(voxel.is_finite() && voxel > 0.0) {
            return Err(GridError::InvalidVoxel {
                min_voxel: min_voxel_for(extent),
            });
        }
        let (cells, columns) = padded_counts(extent, f64::from(voxel));
        if !within_budget(cells, columns) {
            return Err(GridError::TooLarge {
                cells: cells as u64,
                min_voxel: min_voxel_for(extent),
            });
        }
        let dims = extent.map(|e| (e / f64::from(voxel)).ceil() as u32 + 4);
        Ok(GridSpec {
            origin: lo - Vec3::splat(voxel * PADDING_CELLS as f32),
            voxel,
            dims,
        })
    }

    fn columns(&self) -> usize {
        self.dims[0] as usize * self.dims[1] as usize
    }
}

const VOXEL_RANGE_DEFAULT_VOXELS: (f32, f32) = (0.5, 4.0);

pub fn default_voxel(wall: f64) -> f32 {
    (wall / 8.0) as f32
}

pub fn voxel_range(default: f32) -> (f32, f32) {
    let (lo, hi) = VOXEL_RANGE_DEFAULT_VOXELS;
    (lo * default, hi * default)
}

pub fn clamp_voxel(v: f32, default: f32) -> f32 {
    if !(default.is_finite() && default > 0.0) {
        return v;
    }
    if !v.is_finite() {
        return default;
    }
    let (lo, hi) = voxel_range(default);
    v.clamp(lo, hi)
}

pub fn voxel_too_coarse(voxel: f32, wall: f64) -> bool {
    f64::from(voxel) > wall / 5.0
}

pub const COARSE_VOXEL_WARNING: &str =
    "Voxel size exceeds one fifth of the wall thickness; overlap numbers will be unreliable.";

#[derive(Clone, Debug)]
pub struct Occupancy {
    pub spec: GridSpec,
    offsets: Vec<u32>,
    spans: Vec<[u32; 2]>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VoxelizeReport {
    pub odd_columns: u32,
}

struct PreparedTri {
    ccw_in_xy: [DVec3; 3],
    i_cols: [usize; 2],
    j_cols: [usize; 2],
}

fn antisymmetric_edge(a: DVec3, b: DVec3, p: (f64, f64)) -> f64 {
    if (a.x, a.y) <= (b.x, b.y) {
        (b.x - a.x) * (p.1 - a.y) - (b.y - a.y) * (p.0 - a.x)
    } else {
        -((a.x - b.x) * (p.1 - b.y) - (a.y - b.y) * (p.0 - b.x))
    }
}

fn top_left_rule(a: DVec3, b: DVec3) -> bool {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    dy > 0.0 || (dy == 0.0 && dx > 0.0)
}

fn is_sliver_in_xy(v: &[DVec3; 3], area2: f64) -> bool {
    let longest2 = (0..3)
        .map(|k| {
            let d = v[(k + 1) % 3] - v[k];
            d.x * d.x + d.y * d.y
        })
        .fold(0.0, f64::max);
    !area2.is_finite() || area2.abs() <= 1e-10 * longest2
}

fn prepare(mesh: &Mesh, t: [u32; 3], spec: &GridSpec) -> Option<PreparedTri> {
    let mut v = t.map(|i| mesh.positions[i as usize].as_dvec3());
    let area2 = (v[1].x - v[0].x) * (v[2].y - v[0].y) - (v[1].y - v[0].y) * (v[2].x - v[0].x);
    if is_sliver_in_xy(&v, area2) {
        return None;
    }
    if area2 < 0.0 {
        v.swap(1, 2);
    }
    let vox = f64::from(spec.voxel);
    let o = spec.origin.as_dvec3();
    let range = |lo: f64, hi: f64, o: f64, ray_offset: f64, n: u32| -> Option<[usize; 2]> {
        let first = ((lo - ray_offset - o) / vox - 0.5).ceil().max(0.0);
        let last = ((hi - ray_offset - o) / vox - 0.5)
            .floor()
            .min(f64::from(n) - 1.0);
        (first <= last).then_some([first as usize, last as usize])
    };
    let (min, max) = (v[0].min(v[1]).min(v[2]), v[0].max(v[1]).max(v[2]));
    let (ray_dx, ray_dy) = column_ray_offset(vox);
    let i_cols = range(min.x, max.x, o.x, ray_dx, spec.dims[0])?;
    let j_cols = range(min.y, max.y, o.y, ray_dy, spec.dims[1])?;
    Some(PreparedTri {
        ccw_in_xy: v,
        i_cols,
        j_cols,
    })
}

pub fn voxelize(mesh: &Mesh, spec: &GridSpec) -> (Occupancy, VoxelizeReport) {
    let [nx, ny, nz] = spec.dims.map(|d| d as usize);
    let vox = f64::from(spec.voxel);
    let o = spec.origin.as_dvec3();
    let (ray_dx, ray_dy) = column_ray_offset(vox);

    let tris: Vec<PreparedTri> = mesh
        .triangles
        .par_iter()
        .filter_map(|&t| prepare(mesh, t, spec))
        .collect();

    let band_rows = ny.div_ceil(64).max(1);
    let n_bands = ny.div_ceil(band_rows);
    let mut bins: Vec<Vec<u32>> = vec![Vec::new(); n_bands];
    for (t, tri) in tris.iter().enumerate() {
        for bin in &mut bins[tri.j_cols[0] / band_rows..=tri.j_cols[1] / band_rows] {
            bin.push(t as u32);
        }
    }

    struct Band {
        counts: Vec<u32>,
        spans: Vec<[u32; 2]>,
        odd: u32,
    }

    let bands: Vec<Band> = bins
        .par_iter()
        .enumerate()
        .map(|(b, bin)| {
            let (j0, j1) = (b * band_rows, ((b + 1) * band_rows).min(ny));
            let mut crossings: Vec<(u32, f32)> = Vec::new();
            for &t in bin {
                let tri = &tris[t as usize];
                let [a, bv, c] = tri.ccw_in_xy;
                for j in tri.j_cols[0].max(j0)..=tri.j_cols[1].min(j1 - 1) {
                    let py = o.y + (j as f64 + 0.5) * vox + ray_dy;
                    for i in tri.i_cols[0]..=tri.i_cols[1] {
                        let p = (o.x + (i as f64 + 0.5) * vox + ray_dx, py);
                        let (e0, e1, e2) = (
                            antisymmetric_edge(bv, c, p),
                            antisymmetric_edge(c, a, p),
                            antisymmetric_edge(a, bv, p),
                        );
                        let inside = (e0 > 0.0 || (e0 == 0.0 && top_left_rule(bv, c)))
                            && (e1 > 0.0 || (e1 == 0.0 && top_left_rule(c, a)))
                            && (e2 > 0.0 || (e2 == 0.0 && top_left_rule(a, bv)));
                        if inside {
                            let z = (e0 * a.z + e1 * bv.z + e2 * c.z) / (e0 + e1 + e2);
                            crossings.push((((j - j0) * nx + i) as u32, z as f32));
                        }
                    }
                }
            }
            crossings.sort_unstable_by(|x, y| x.0.cmp(&y.0).then(x.1.total_cmp(&y.1)));

            let cols = (j1 - j0) * nx;
            let mut counts = Vec::with_capacity(cols);
            let mut spans: Vec<[u32; 2]> = Vec::new();
            let mut odd = 0;
            let mut at = 0;
            let first_cell_at_or_above = |z: f32| -> u32 {
                let k = ((f64::from(z) - o.z) / vox - 0.5).ceil();
                k.clamp(0.0, nz as f64) as u32
            };
            for col in 0..cols as u32 {
                let end = at + crossings[at..].partition_point(|c| c.0 == col);
                let start = spans.len();
                let mut zs = &crossings[at..end];
                if zs.len() % 2 == 1 {
                    odd += 1;
                    zs = &zs[..zs.len() - 1];
                }
                for pair in zs.chunks_exact(2) {
                    let (k0, k1) = (
                        first_cell_at_or_above(pair[0].1),
                        first_cell_at_or_above(pair[1].1),
                    );
                    if k1 <= k0 {
                        continue;
                    }
                    match spans[start..].last_mut() {
                        Some(last) if last[1] >= k0 => last[1] = last[1].max(k1),
                        _ => spans.push([k0, k1]),
                    }
                }
                counts.push((spans.len() - start) as u32);
                at = end;
            }
            Band { counts, spans, odd }
        })
        .collect();

    let mut offsets = Vec::with_capacity(nx * ny + 1);
    let mut spans = Vec::with_capacity(bands.iter().map(|b| b.spans.len()).sum());
    let mut odd_columns = 0;
    offsets.push(0u32);
    for band in bands {
        let mut running = *offsets.last().unwrap_or(&0);
        for n in band.counts {
            running += n;
            offsets.push(running);
        }
        spans.extend(band.spans);
        odd_columns += band.odd;
    }
    (
        Occupancy {
            spec: *spec,
            offsets,
            spans,
        },
        VoxelizeReport { odd_columns },
    )
}

impl Occupancy {
    pub fn column(&self, i: u32, j: u32) -> &[[u32; 2]] {
        let [nx, ny, _] = self.spec.dims;
        if i >= nx || j >= ny {
            return &[];
        }
        let col = j as usize * nx as usize + i as usize;
        &self.spans[self.offsets[col] as usize..self.offsets[col + 1] as usize]
    }

    pub fn count(&self) -> u64 {
        self.spans.iter().map(|s| u64::from(s[1] - s[0])).sum()
    }

    pub fn contains(&self, i: u32, j: u32, k: u32) -> bool {
        let col = self.column(i, j);
        let n = col.partition_point(|s| s[1] <= k);
        col.get(n).is_some_and(|s| s[0] <= k)
    }

    pub fn contains_point(&self, p: Vec3) -> bool {
        let q = (p - self.spec.origin) / self.spec.voxel;
        if !q.is_finite() || q.cmplt(Vec3::ZERO).any() {
            return false;
        }
        self.contains(q.x as u32, q.y as u32, q.z as u32)
    }

    pub fn and(&self, o: &Occupancy) -> Occupancy {
        self.combine(o, |a, b| a && b)
    }

    pub fn or(&self, o: &Occupancy) -> Occupancy {
        self.combine(o, |a, b| a || b)
    }

    pub fn and_not(&self, o: &Occupancy) -> Occupancy {
        self.combine(o, |a, b| a && !b)
    }

    fn combine(&self, o: &Occupancy, op: impl Fn(bool, bool) -> bool) -> Occupancy {
        assert_eq!(self.spec, o.spec, "occupancies must share a grid");
        let cols = self.spec.columns();
        let mut offsets = Vec::with_capacity(cols + 1);
        let mut spans: Vec<[u32; 2]> = Vec::new();
        offsets.push(0u32);
        let mut cuts: Vec<u32> = Vec::new();
        for col in 0..cols {
            let a = &self.spans[self.offsets[col] as usize..self.offsets[col + 1] as usize];
            let b = &o.spans[o.offsets[col] as usize..o.offsets[col + 1] as usize];
            let start = spans.len();
            if !(a.is_empty() && b.is_empty()) {
                cuts.clear();
                cuts.extend(a.iter().chain(b).flat_map(|s| s.iter().copied()));
                cuts.sort_unstable();
                cuts.dedup();
                let (mut ia, mut ib) = (0, 0);
                for w in cuts.windows(2) {
                    let (lo, hi) = (w[0], w[1]);
                    while ia < a.len() && a[ia][1] <= lo {
                        ia += 1;
                    }
                    while ib < b.len() && b[ib][1] <= lo {
                        ib += 1;
                    }
                    let in_a = ia < a.len() && a[ia][0] <= lo;
                    let in_b = ib < b.len() && b[ib][0] <= lo;
                    if op(in_a, in_b) {
                        match spans[start..].last_mut() {
                            Some(last) if last[1] == lo => last[1] = hi,
                            _ => spans.push([lo, hi]),
                        }
                    }
                }
            }
            offsets.push(spans.len() as u32);
        }
        Occupancy {
            spec: self.spec,
            offsets,
            spans,
        }
    }
}

pub fn dice(a: &Occupancy, b: &Occupancy) -> f64 {
    let denom = a.count() + b.count();
    if denom == 0 {
        0.0
    } else {
        2.0 * a.and(b).count() as f64 / denom as f64
    }
}

pub fn jaccard(a: &Occupancy, b: &Occupancy) -> f64 {
    let inter = a.and(b).count();
    let union = a.count() + b.count() - inter;
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{boxy, cube, open_top_cube, uv_sphere};
    use glam::Vec3;
    use std::f64::consts::PI;

    #[test]
    fn grid_aligned_cube_voxelizes_exactly() {
        let m = cube(Vec3::ZERO, 10.0);
        let spec = GridSpec::covering(m.bounds().unwrap(), m.bounds().unwrap(), 1.0).unwrap();
        let (o, rep) = voxelize(&m, &spec);
        assert_eq!((o.count(), rep.odd_columns), (1000, 0));
    }

    #[test]
    fn sphere_volume_within_two_percent() {
        let r = 20.0f32;
        let m = uv_sphere(Vec3::new(0.3, -0.2, 0.1), r, 64, 128);
        let spec = GridSpec::covering(m.bounds().unwrap(), m.bounds().unwrap(), 1.0).unwrap();
        let (o, rep) = voxelize(&m, &spec);
        let exact = 4.0 / 3.0 * PI * f64::from(r).powi(3);
        let err = (o.count() as f64 - exact).abs() / exact;
        println!(
            "sphere volume: count {} exact {exact:.1} rel err {err:.5}",
            o.count()
        );
        assert_eq!(rep.odd_columns, 0);
        assert!(err < 0.02, "relative error {err}");
    }

    fn lens_dice(r: f64, d: f64) -> f64 {
        let lens = PI * (4.0 * r + d) * (2.0 * r - d).powi(2) / 12.0;
        lens / (4.0 / 3.0 * PI * r.powi(3))
    }

    #[test]
    fn offset_spheres_dice_matches_analytic() {
        let (r, d) = (20.0f32, 10.0f32);
        let a = uv_sphere(Vec3::ZERO, r, 64, 128);
        let b = uv_sphere(Vec3::new(d, 0.0, 0.0), r, 64, 128);
        let spec = GridSpec::covering(a.bounds().unwrap(), b.bounds().unwrap(), 0.5).unwrap();
        let (oa, _) = voxelize(&a, &spec);
        let (ob, _) = voxelize(&b, &spec);
        let analytic = lens_dice(f64::from(r), f64::from(d));
        let got = dice(&oa, &ob);
        println!(
            "dice {got:.5} analytic {analytic:.5} diff {:.5}",
            (got - analytic).abs()
        );
        assert!((got - analytic).abs() < 0.02);
        let j = jaccard(&oa, &ob);
        assert!((j - got / (2.0 - got)).abs() < 1e-12);
    }

    #[test]
    fn identical_occupancies_have_dice_one_and_disjoint_zero() {
        let a = cube(Vec3::ZERO, 10.0);
        let b = cube(Vec3::new(100.0, 0.0, 0.0), 10.0);
        let spec = GridSpec::covering(a.bounds().unwrap(), b.bounds().unwrap(), 1.0).unwrap();
        let (oa, _) = voxelize(&a, &spec);
        let (ob, _) = voxelize(&b, &spec);
        assert_eq!(dice(&oa, &oa), 1.0);
        assert_eq!(jaccard(&oa, &oa), 1.0);
        assert_eq!(dice(&oa, &ob), 0.0);
        assert_eq!(jaccard(&oa, &ob), 0.0);
        let empty = oa.and(&ob);
        assert_eq!(empty.count(), 0);
        assert_eq!(dice(&empty, &empty), 0.0);
        assert_eq!(jaccard(&empty, &empty), 0.0);
    }

    #[test]
    fn mesh_with_a_hole_does_not_panic() {
        let m = open_top_cube(Vec3::ZERO, 10.0);
        let spec = GridSpec::covering(m.bounds().unwrap(), m.bounds().unwrap(), 1.0).unwrap();
        let (o, rep) = voxelize(&m, &spec);
        assert!(rep.odd_columns > 0 || o.count() <= 1000);
        assert!(o.count() <= 1000);
    }

    #[test]
    fn oversized_grid_is_refused_before_allocation() {
        let m = cube(Vec3::ZERO, 10_000.0);
        match GridSpec::covering(m.bounds().unwrap(), m.bounds().unwrap(), 0.1) {
            Err(GridError::TooLarge { min_voxel, .. }) => assert!(min_voxel > 0.1),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn default_voxel_is_an_eighth_of_wall_thickness() {
        let m = boxy(Vec3::ZERO, Vec3::new(1000.0, 1000.0, 40.0), 100.0);
        let wall = m.mean_wall_thickness();
        assert_eq!(default_voxel(wall), (wall / 8.0) as f32);
        assert!(voxel_too_coarse(default_voxel(wall) * 1.7, wall));
        assert!(!voxel_too_coarse(default_voxel(wall), wall));
    }

    #[test]
    fn a_voxel_of_exactly_a_fifth_of_the_wall_is_not_coarse() {
        assert!(!voxel_too_coarse(0.25, 1.25));
        assert!(voxel_too_coarse(0.25, 1.249_999));
    }

    #[test]
    fn a_column_outside_the_grid_is_empty() {
        let m = cube(Vec3::ZERO, 10.0);
        let spec = GridSpec::covering(m.bounds().unwrap(), m.bounds().unwrap(), 1.0).unwrap();
        let (o, _) = voxelize(&m, &spec);
        let [nx, ny, _] = spec.dims;
        assert_eq!(o.column(4, 4), &[[2, 12]]);
        assert!(o.column(nx + 4, 3).is_empty());
        assert!(o.column(4, ny).is_empty());
    }

    #[test]
    fn voxel_clamp_follows_default() {
        assert_eq!(voxel_range(5.0), (2.5, 20.0));
        assert_eq!(clamp_voxel(100.0, 5.0), 20.0);
        assert_eq!(clamp_voxel(1.0, 5.0), 2.5);
        assert_eq!(clamp_voxel(7.0, 5.0), 7.0);
        assert_eq!(clamp_voxel(f32::NAN, 5.0), 5.0);
        assert_eq!(clamp_voxel(3.0, 0.0), 3.0, "no usable default: leave it");
    }

    #[test]
    fn min_voxel_actually_fits_the_budget() {
        let m = cube(Vec3::ZERO, 10_000.0);
        let Err(GridError::TooLarge { cells, min_voxel }) =
            GridSpec::covering(m.bounds().unwrap(), m.bounds().unwrap(), 0.1)
        else {
            panic!("expected TooLarge");
        };
        assert!(cells > MAX_GRID_CELLS);
        let spec = GridSpec::covering(m.bounds().unwrap(), m.bounds().unwrap(), min_voxel).unwrap();
        let n: u64 = spec.dims.iter().map(|&d| u64::from(d)).product();
        assert!(n <= MAX_GRID_CELLS);
        assert!(
            n as f64 > 0.9 * MAX_GRID_CELLS as f64,
            "min_voxel is not tight: {n}"
        );
        let msg = GridError::TooLarge { cells, min_voxel }.to_string();
        assert!(
            msg.contains("cells") && msg.contains("voxel size of at least"),
            "{msg}"
        );
        let _: &dyn std::error::Error = &GridError::Empty;
    }

    #[test]
    fn flat_box_over_the_column_cap_is_refused_and_min_voxel_fits_both() {
        let bounds = (Vec3::ZERO, Vec3::new(100_000.0, 100_000.0, 1.0));
        let Err(GridError::TooLarge { min_voxel, .. }) = GridSpec::covering(bounds, bounds, 1.0)
        else {
            panic!("expected TooLarge");
        };
        assert!(min_voxel > 1.0);
        let spec = GridSpec::covering(bounds, bounds, min_voxel).unwrap();
        let cols = u64::from(spec.dims[0]) * u64::from(spec.dims[1]);
        let cells = cols * u64::from(spec.dims[2]);
        assert!(cols <= MAX_GRID_COLUMNS && cells <= MAX_GRID_CELLS);
        assert!(
            cols as f64 > 0.9 * MAX_GRID_COLUMNS as f64,
            "not tight: {cols}"
        );
    }

    #[test]
    fn tiny_valid_voxel_on_a_large_object_is_oversize_not_invalid() {
        let m = cube(Vec3::ZERO, 10_000.0);
        let e = GridSpec::covering(m.bounds().unwrap(), m.bounds().unwrap(), 1e-3).unwrap_err();
        assert!(matches!(e, GridError::TooLarge { cells, .. } if cells == u64::MAX));
        assert!(e.to_string().starts_with("Grid would have"), "{e}");
    }

    #[test]
    fn invalid_voxel_message_differs_from_oversize() {
        let m = cube(Vec3::ZERO, 10.0);
        let e = GridSpec::covering(m.bounds().unwrap(), m.bounds().unwrap(), f32::NAN).unwrap_err();
        assert!(matches!(e, GridError::InvalidVoxel { .. }));
        assert!(e
            .to_string()
            .starts_with("Invalid voxel size; use a voxel size of at least"));
        let big = cube(Vec3::ZERO, 10_000.0);
        let e = GridSpec::covering(big.bounds().unwrap(), big.bounds().unwrap(), 0.1).unwrap_err();
        assert!(matches!(e, GridError::TooLarge { .. }));
        assert!(e.to_string().starts_with("Grid would have"));
    }

    #[test]
    fn bad_voxel_and_bad_bounds_are_errors() {
        let m = cube(Vec3::ZERO, 10.0);
        for v in [0.0f32, -1.0, f32::NAN, f32::INFINITY] {
            match GridSpec::covering(m.bounds().unwrap(), m.bounds().unwrap(), v) {
                Err(GridError::InvalidVoxel { min_voxel }) => {
                    assert!(min_voxel.is_finite() && min_voxel > 0.0);
                }
                other => panic!("{other:?}"),
            }
        }
        let bad = (Vec3::splat(f32::NAN), Vec3::ONE);
        assert!(matches!(
            GridSpec::covering(bad, m.bounds().unwrap(), 1.0),
            Err(GridError::Empty)
        ));
    }

    #[test]
    fn covering_pads_two_cells_each_side() {
        let m = cube(Vec3::ZERO, 10.0);
        let s = GridSpec::covering(m.bounds().unwrap(), m.bounds().unwrap(), 1.0).unwrap();
        assert_eq!(s.origin, Vec3::splat(-2.0));
        assert_eq!(s.dims, [14, 14, 14]);
    }

    #[test]
    fn boolean_ops_and_queries() {
        let a = cube(Vec3::ZERO, 10.0);
        let b = cube(Vec3::new(5.0, 0.0, 0.0), 10.0);
        let spec = GridSpec::covering(a.bounds().unwrap(), b.bounds().unwrap(), 1.0).unwrap();
        let (oa, _) = voxelize(&a, &spec);
        let (ob, _) = voxelize(&b, &spec);
        assert_eq!(oa.and(&ob).count(), 500);
        assert_eq!(oa.or(&ob).count(), 1500);
        assert_eq!(oa.and_not(&ob).count(), 500);
        assert_eq!(ob.and_not(&oa).count(), 500);
        assert!(oa.contains_point(Vec3::new(1.0, 1.0, 1.0)));
        assert!(!oa.contains_point(Vec3::new(11.0, 1.0, 1.0)));
        assert!(!oa.contains_point(Vec3::new(-50.0, 1.0, 1.0)));
        assert!(!oa.contains_point(Vec3::new(f32::NAN, 1.0, 1.0)));
        assert_eq!(oa.column(4, 4), &[[2, 12]]);
        assert!(oa.contains(4, 4, 2) && !oa.contains(4, 4, 12) && !oa.contains(4, 4, 1));
        let c = cube(Vec3::new(0.0, 0.0, 10.0), 10.0);
        let spec2 = GridSpec::covering(a.bounds().unwrap(), c.bounds().unwrap(), 1.0).unwrap();
        let (o1, _) = voxelize(&a, &spec2);
        let (o2, _) = voxelize(&c, &spec2);
        let u = o1.or(&o2);
        assert_eq!(u.column(4, 4), &[[2, 22]]);
    }

    #[test]
    fn thin_sheet_is_sparse_and_exact() {
        let m = boxy(Vec3::ZERO, Vec3::new(200.0, 200.0, 8.0), 25.0);
        let spec = GridSpec::covering(m.bounds().unwrap(), m.bounds().unwrap(), 2.0).unwrap();
        let (o, rep) = voxelize(&m, &spec);
        assert_eq!(rep.odd_columns, 0);
        assert_eq!(o.count(), 100 * 100 * 4);
    }

    #[test]
    fn empty_mesh_gives_empty_occupancy() {
        let m = crate::mesh::Mesh::default();
        let spec = GridSpec::covering(
            (Vec3::ZERO, Vec3::splat(4.0)),
            (Vec3::ZERO, Vec3::splat(4.0)),
            1.0,
        )
        .unwrap();
        let (o, rep) = voxelize(&m, &spec);
        assert_eq!((o.count(), rep.odd_columns), (0, 0));
    }
}
