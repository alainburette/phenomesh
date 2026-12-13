use crate::grid::{GridSpec, Occupancy};
use crate::mesh::Mesh;
use glam::Vec3;

const NO_VERTEX: u32 = u32::MAX;
const EMPTY_BORDER: usize = 1;

fn corner(c: usize) -> Vec3 {
    Vec3::new((c & 1) as f32, ((c >> 1) & 1) as f32, ((c >> 2) & 1) as f32)
}

fn vertex_table() -> [Vec3; 256] {
    let mut table = [Vec3::splat(0.5); 256];
    for (config, local) in table.iter_mut().enumerate() {
        let inside = |c: usize| (config >> c) & 1 == 1;
        let (mut sum, mut n) = (Vec3::ZERO, 0.0f32);
        for a in 0..8 {
            for axis in 0..3 {
                let b = a | (1 << axis);
                if b != a && inside(a) != inside(b) {
                    sum += 0.5 * (corner(a) + corner(b));
                    n += 1.0;
                }
            }
        }
        if n > 0.0 {
            *local = sum / n;
        }
    }
    table
}

struct Layer {
    nx: usize,
    ny: usize,
    words: usize,
    bits: Vec<u64>,
}

impl Layer {
    fn new(nx: usize, ny: usize) -> Layer {
        let words = (nx + 2 * EMPTY_BORDER).div_ceil(64);
        Layer {
            nx,
            ny,
            words,
            bits: vec![0; words * (ny + 2 * EMPTY_BORDER)],
        }
    }

    fn row(&self, r: usize) -> &[u64] {
        &self.bits[r * self.words..(r + 1) * self.words]
    }

    fn slot(&self, i: usize, j: usize) -> (usize, u64) {
        let (p, r) = (i + EMPTY_BORDER, j + EMPTY_BORDER);
        (r * self.words + p / 64, 1 << (p % 64))
    }

    fn toggle_corner(&mut self, i: usize, j: usize) {
        let (word, bit) = self.slot(i, j);
        self.bits[word] ^= bit;
    }
}

fn bit(row: &[u64], p: usize) -> usize {
    ((row[p / 64] >> (p % 64)) & 1) as usize
}

fn shift_down_one(at: impl Fn(usize) -> u64, w: usize, words: usize) -> u64 {
    let next = if w + 1 < words { at(w + 1) << 63 } else { 0 };
    (at(w) >> 1) | next
}

fn each_bit(mut word: u64, w: usize, mut f: impl FnMut(usize)) {
    while word != 0 {
        f(w * 64 + word.trailing_zeros() as usize);
        word &= word - 1;
    }
}

struct Flips {
    layer_offsets: Vec<usize>,
    columns: Vec<u32>,
}

impl Flips {
    fn new(occ: &Occupancy) -> Flips {
        let [nx, ny, nz] = occ.spec.dims;
        let every_column = || (0..ny).flat_map(move |j| (0..nx).map(move |i| (i, j)));
        let mut layer_offsets = vec![0usize; nz as usize + 2];
        for (i, j) in every_column() {
            for s in occ.column(i, j) {
                layer_offsets[s[0] as usize + 1] += 1;
                layer_offsets[s[1] as usize + 1] += 1;
            }
        }
        let mut total = 0;
        for s in &mut layer_offsets {
            total += *s;
            *s = total;
        }
        let mut fill = layer_offsets.clone();
        let mut columns = vec![0u32; total];
        for (i, j) in every_column() {
            for s in occ.column(i, j) {
                for k in s.map(|k| k as usize) {
                    columns[fill[k]] = j * nx + i;
                    fill[k] += 1;
                }
            }
        }
        Flips {
            layer_offsets,
            columns,
        }
    }

    fn at(&self, k: usize) -> &[u32] {
        &self.columns[self.layer_offsets[k]..self.layer_offsets[k + 1]]
    }

    fn range(&self) -> Option<(usize, usize)> {
        let mut layers = (0..self.layer_offsets.len() - 1).filter(|&k| !self.at(k).is_empty());
        let first = layers.next()?;
        Some((first, layers.next_back().unwrap_or(first)))
    }
}

pub fn surface_nets(occ: &Occupancy) -> Mesh {
    let flips = Flips::new(occ);
    let Some((k_first, k_last)) = flips.range() else {
        return Mesh::default();
    };
    let spec = occ.spec;
    let [nx, ny, _] = spec.dims.map(|d| d as usize);
    let table = vertex_table();
    let mut sweep = DualSweep::new(nx, ny);
    let mut mesh = Mesh::default();
    for kd in k_first..=k_last {
        sweep.step_up(flips.at(kd));
        place_vertices(
            &sweep.below,
            &sweep.above,
            kd,
            &spec,
            &table,
            &mut sweep.cur,
            &mut mesh,
        );
        stitch_z(&sweep.below, &sweep.above, &sweep.cur, &mut mesh);
        if kd > k_first {
            stitch_xy(&sweep.below, &sweep.prev, &sweep.cur, &mut mesh);
        }
    }
    debug_assert!(
        sweep.above.bits.iter().all(|&w| w == 0),
        "inside corners remain above the last flip"
    );
    mesh
}

struct DualSweep {
    below: Layer,
    above: Layer,
    prev: Vec<u32>,
    cur: Vec<u32>,
}

impl DualSweep {
    fn new(nx: usize, ny: usize) -> DualSweep {
        let dual_cells = (nx + 1) * (ny + 1);
        DualSweep {
            below: Layer::new(nx, ny),
            above: Layer::new(nx, ny),
            prev: vec![NO_VERTEX; dual_cells],
            cur: vec![NO_VERTEX; dual_cells],
        }
    }

    fn step_up(&mut self, flipped_columns: &[u32]) {
        self.below.bits.copy_from_slice(&self.above.bits);
        let nx = self.above.nx;
        for &col in flipped_columns {
            let col = col as usize;
            self.above.toggle_corner(col % nx, col / nx);
        }
        std::mem::swap(&mut self.prev, &mut self.cur);
        if cfg!(debug_assertions) {
            self.cur.fill(NO_VERTEX);
        }
    }
}

fn place_vertices(
    below: &Layer,
    above: &Layer,
    kd: usize,
    spec: &GridSpec,
    table: &[Vec3; 256],
    dual_vertex_ids: &mut [u32],
    mesh: &mut Mesh,
) {
    let dnx = below.nx + 1;
    for e in 0..=below.ny {
        let rows = [
            below.row(e),
            below.row(e + 1),
            above.row(e),
            above.row(e + 1),
        ];
        let any = |w: usize| rows.iter().fold(0, |acc, r| acc | r[w]);
        let all = |w: usize| rows.iter().fold(!0, |acc, r| acc & r[w]);
        for w in 0..below.words {
            let some_inside = any(w) | shift_down_one(any, w, below.words);
            let all_inside = all(w) & shift_down_one(all, w, below.words);
            each_bit(some_inside & !all_inside, w, |d| {
                let config = rows.iter().enumerate().fold(0, |c, (n, r)| {
                    c | ((bit(r, d) | (bit(r, d + 1) << 1)) << (2 * n))
                });
                let cell = Vec3::new(d as f32, e as f32, kd as f32) - 0.5;
                dual_vertex_ids[e * dnx + d] = mesh.positions.len() as u32;
                mesh.positions
                    .push(spec.origin + spec.voxel * (cell + table[config]));
            });
        }
    }
}

fn stitch_z(below: &Layer, above: &Layer, dual_vertex_ids: &[u32], mesh: &mut Mesh) {
    let dnx = below.nx + 1;
    for q in 1..=below.ny {
        let (lower, upper) = (below.row(q), above.row(q));
        for w in 0..below.words {
            each_bit(lower[w] ^ upper[w], w, |p| {
                let at = |x: usize, y: usize| dual_vertex_ids[y * dnx + x];
                let ring = [at(p - 1, q - 1), at(p, q - 1), at(p, q), at(p - 1, q)];
                push_quad(mesh, ring, InsideCorner::from_lower_end(lower, p));
            });
        }
    }
}

fn stitch_xy(
    corners: &Layer,
    dual_vertex_ids_below: &[u32],
    dual_vertex_ids_above: &[u32],
    mesh: &mut Mesh,
) {
    let dnx = corners.nx + 1;
    for q in 0..=corners.ny {
        let (row, next_row) = (corners.row(q), corners.row(q + 1));
        for w in 0..corners.words {
            if q > 0 {
                each_bit(x_edge_flips(row, w), w, |p| {
                    let (a, b) = ((q - 1) * dnx + p, q * dnx + p);
                    let ring = [
                        dual_vertex_ids_below[a],
                        dual_vertex_ids_below[b],
                        dual_vertex_ids_above[b],
                        dual_vertex_ids_above[a],
                    ];
                    push_quad(mesh, ring, InsideCorner::from_lower_end(row, p));
                });
            }
            each_bit(y_edge_flips(row, next_row, w), w, |p| {
                let (a, b) = (q * dnx + p - 1, q * dnx + p);
                let ring = [
                    dual_vertex_ids_below[a],
                    dual_vertex_ids_above[a],
                    dual_vertex_ids_above[b],
                    dual_vertex_ids_below[b],
                ];
                push_quad(mesh, ring, InsideCorner::from_lower_end(row, p));
            });
        }
    }
}

fn x_edge_flips(row: &[u64], w: usize) -> u64 {
    row[w] ^ shift_down_one(|w| row[w], w, row.len())
}

fn y_edge_flips(row: &[u64], next_row: &[u64], w: usize) -> u64 {
    row[w] ^ next_row[w]
}

enum InsideCorner {
    Lower,
    Upper,
}

impl InsideCorner {
    fn from_lower_end(row: &[u64], p: usize) -> InsideCorner {
        if bit(row, p) == 1 {
            InsideCorner::Lower
        } else {
            InsideCorner::Upper
        }
    }
}

fn push_quad(mesh: &mut Mesh, ring_facing_plus_axis: [u32; 4], inside: InsideCorner) {
    let ring = ring_facing_plus_axis;
    debug_assert!(
        !ring.contains(&NO_VERTEX),
        "quad around an unmixed dual cell"
    );
    let v = match inside {
        InsideCorner::Lower => ring,
        InsideCorner::Upper => [ring[0], ring[3], ring[2], ring[1]],
    };
    let p = v.map(|i| mesh.positions[i as usize]);
    let tris = if p[0].distance_squared(p[2]) <= p[1].distance_squared(p[3]) {
        [[v[0], v[1], v[2]], [v[0], v[2], v[3]]]
    } else {
        [[v[0], v[1], v[3]], [v[1], v[2], v[3]]]
    };
    mesh.triangles.extend(tris);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{default_voxel, voxelize, GridSpec};
    use crate::repair::repair;
    use crate::stl::read_stl;
    use crate::test_support::{cube, example_stl, uv_sphere};
    use glam::Vec3;
    use std::collections::HashMap;
    use std::f64::consts::PI;
    use std::time::Instant;

    fn voxelized(m: &Mesh, voxel: f32) -> Occupancy {
        let b = m.bounds().unwrap();
        let spec = GridSpec::covering(b, b, voxel).unwrap();
        voxelize(m, &spec).0
    }

    fn assert_closed_and_consistent(m: &Mesh) {
        let (_, r) = repair(m);
        assert_eq!(r.boundary_edges, 0, "{r:?}");
        assert!(r.closed(), "{r:?}");
        let mut net: HashMap<(u32, u32), i32> = HashMap::new();
        for t in &m.triangles {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                *net.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
            }
        }
        let bad = net.values().filter(|&&n| n != 0).count();
        assert_eq!(bad, 0, "{bad} edges are not walked once each way");
    }

    #[test]
    fn single_voxel_gives_a_closed_outward_mesh() {
        let occ = voxelized(&cube(Vec3::ZERO, 1.0), 1.0);
        assert_eq!(occ.count(), 1);
        let m = surface_nets(&occ);
        assert_closed_and_consistent(&m);
        assert!(m.signed_volume() > 0.0);
        assert_eq!((m.positions.len(), m.triangles.len()), (8, 12));
        for p in &m.positions {
            let d = (*p - Vec3::splat(0.5)).abs();
            assert!(
                (d - Vec3::splat(1.0 / 6.0)).abs().max_element() < 1e-5,
                "{p}"
            );
        }
        assert!((m.signed_volume() - 1.0 / 27.0).abs() < 1e-5);
    }

    #[test]
    fn sphere_surface_area_within_five_percent() {
        let r = 20.0f32;
        let occ = voxelized(&uv_sphere(Vec3::new(0.3, -0.2, 0.1), r, 64, 128), 1.0);
        let m = surface_nets(&occ);
        assert_closed_and_consistent(&m);
        let r = f64::from(r);
        let (area, volume) = (4.0 * PI * r * r, 4.0 / 3.0 * PI * r.powi(3));
        let area_err = (m.area() - area) / area;
        let volume_err = (m.signed_volume() - volume) / volume;
        println!(
            "sphere r=20 voxel 1: area rel err {area_err:+.5}, volume rel err {volume_err:+.5}"
        );
        assert!(area_err.abs() < 0.05, "area relative error {area_err}");
        assert!(
            volume_err.abs() < 0.03,
            "volume relative error {volume_err}"
        );
    }

    #[test]
    fn empty_occupancy_gives_empty_mesh() {
        let a = cube(Vec3::ZERO, 1.0);
        let b = cube(Vec3::new(50.0, 0.0, 0.0), 1.0);
        let spec = GridSpec::covering(a.bounds().unwrap(), b.bounds().unwrap(), 1.0).unwrap();
        let (oa, ob) = (voxelize(&a, &spec).0, voxelize(&b, &spec).0);
        assert_eq!((oa.count(), ob.count()), (1, 1));
        assert!(surface_nets(&oa.and(&ob)).is_empty());
    }

    #[test]
    fn occupancy_touching_the_grid_border_is_still_closed() {
        let spec = GridSpec {
            origin: Vec3::ZERO,
            voxel: 1.0,
            dims: [3, 4, 5],
        };
        let (occ, _) = voxelize(
            &crate::test_support::boxy(Vec3::ZERO, Vec3::new(3.0, 4.0, 5.0), 1.0),
            &spec,
        );
        assert_eq!(occ.count(), 60);
        let m = surface_nets(&occ);
        assert_closed_and_consistent(&m);
        assert!(m.signed_volume() > 0.0);
    }

    #[test]
    fn union_of_offset_spheres_is_closed_and_outward() {
        let a = uv_sphere(Vec3::ZERO, 10.0, 32, 64);
        let b = uv_sphere(Vec3::new(7.0, 3.0, -2.0), 9.0, 32, 64);
        let spec = GridSpec::covering(a.bounds().unwrap(), b.bounds().unwrap(), 0.7).unwrap();
        let (oa, ob) = (voxelize(&a, &spec).0, voxelize(&b, &spec).0);
        for occ in [oa.or(&ob), oa.and(&ob)] {
            let m = surface_nets(&occ);
            assert_closed_and_consistent(&m);
            let cells = occ.count() as f64 * f64::powi(0.7, 3);
            let err = (m.signed_volume() - cells) / cells;
            assert!(err.abs() < 0.05, "volume vs cell count: {err}");
        }
    }

    #[test]
    #[ignore = "needs the example STL; run scripts/run-example-tests.sh"]
    fn example_surface_nets_timing() {
        let p = example_stl().expect("example STL not found");
        let wt = read_stl(&p).unwrap();
        let voxel = default_voxel(wt.mean_wall_thickness());
        let b = wt.bounds().unwrap();
        let spec = GridSpec::covering(b, b, voxel).unwrap();
        let (occ, _) = voxelize(&wt, &spec);
        let t = Instant::now();
        let m = surface_nets(&occ);
        let secs = t.elapsed().as_secs_f64();
        println!(
            "example: grid {:?}, voxel {voxel}, {} cells inside -> {} vertices, {} triangles in {secs:.3} s",
            spec.dims,
            occ.count(),
            m.positions.len(),
            m.triangles.len()
        );
        assert_closed_and_consistent(&m);
        let cells = occ.count() as f64 * f64::from(voxel).powi(3);
        let err = (m.signed_volume() - cells) / cells;
        println!("example: volume vs cell count {err:+.5}");
        assert!(err.abs() < 0.05, "volume vs cell count: {err}");
    }
}
