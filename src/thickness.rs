use crate::distance::{weighted_percentile, Correspondence};
use crate::mesh::Mesh;
use crate::spatial::MeshIndex;
use glam::Vec3;
use rayon::prelude::*;

pub const RAYS: usize = 9;
pub const CONE_DEG: f32 = 20.0;

fn mean_edge_length(mesh: &Mesh) -> f32 {
    let mut sum = 0.0f64;
    let mut n = 0usize;
    for t in &mesh.triangles {
        for k in 0..3 {
            let a = mesh.positions[t[k] as usize];
            let b = mesh.positions[t[(k + 1) % 3] as usize];
            sum += f64::from((a - b).length());
            n += 1;
        }
    }
    if n == 0 {
        0.0
    } else {
        (sum / n as f64) as f32
    }
}

pub fn thickness(mesh: &Mesh, normals: &[Vec3], idx: &MeshIndex) -> Vec<f32> {
    let (lo, hi) = mesh.bounds().unwrap_or_default();
    let max_t = (hi - lo).length().max(f32::MIN_POSITIVE);
    let self_hit_offset = 1e-3 * mean_edge_length(mesh);
    let (sin_c, cos_c) = CONE_DEG.to_radians().sin_cos();

    mesh.positions
        .par_iter()
        .zip(normals.par_iter())
        .map(|(&p, &n)| {
            let axis = -n;
            if !axis.is_finite() || axis.length_squared() < 0.5 {
                return f32::NAN;
            }
            let axis = axis.normalize();
            let u = axis.any_orthonormal_vector();
            let v = axis.cross(u);

            let mut samples = [0.0f32; RAYS];
            let mut count = 0usize;
            for k in 0..RAYS {
                let (dir, cos_to_axis) = if k == 0 {
                    (axis, 1.0)
                } else {
                    let phi = std::f32::consts::TAU * (k - 1) as f32 / (RAYS - 1) as f32;
                    let (s, c) = phi.sin_cos();
                    ((axis * cos_c + (u * c + v * s) * sin_c).normalize(), cos_c)
                };
                let exit = idx
                    .first_hit(p + dir * self_hit_offset, dir, max_t)
                    .filter(|hit| hit.face_normal.dot(dir) > 0.0);
                if let Some(exit) = exit {
                    samples[count] = (exit.t + self_hit_offset) * cos_to_axis;
                    count += 1;
                }
            }
            median(&mut samples[..count])
        })
        .collect()
}

fn median(s: &mut [f32]) -> f32 {
    if s.is_empty() {
        return f32::NAN;
    }
    s.sort_by(f32::total_cmp);
    let m = s.len() / 2;
    if s.len() % 2 == 1 {
        s[m]
    } else {
        0.5 * (s[m - 1] + s[m])
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ThicknessStats {
    pub mean: f64,
    pub median: f64,
    pub p95: f64,
}

pub fn thickness_stats(t: &[f32], areas: &[f32]) -> ThicknessStats {
    let (mut sw, mut swt) = (0.0f64, 0.0f64);
    for (&t, &w) in t.iter().zip(areas) {
        if !t.is_nan() {
            sw += f64::from(w);
            swt += f64::from(w) * f64::from(t);
        }
    }
    ThicknessStats {
        mean: if sw > 0.0 { swt / sw } else { f64::NAN },
        median: weighted_percentile(t, areas, 0.5),
        p95: weighted_percentile(t, areas, 0.95),
    }
}

pub fn thickness_difference(
    wt_thick: &[f32],
    ko_thick: &[f32],
    ko_mesh: &Mesh,
    wt_to_ko: &Correspondence,
) -> Vec<f32> {
    wt_thick
        .par_iter()
        .enumerate()
        .map(|(i, &wt)| {
            let tri = ko_mesh.triangles[wt_to_ko.face[i] as usize];
            let c = wt_to_ko.closest[i];
            let nearest = tri
                .iter()
                .copied()
                .min_by(|&a, &b| {
                    let da = (ko_mesh.positions[a as usize] - c).length_squared();
                    let db = (ko_mesh.positions[b as usize] - c).length_squared();
                    da.total_cmp(&db)
                })
                .expect("a triangle has three vertices");
            wt - ko_thick[nearest as usize]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distance::signed_distances;
    use crate::test_support::{boxy, example_stl};

    fn med(v: &[f32]) -> f32 {
        let mut v = v.to_vec();
        median(&mut v)
    }

    #[test]
    fn slab_thickness_is_the_perpendicular_distance_not_the_slanted_ray_length() {
        let slab = boxy(Vec3::ZERO, Vec3::new(400.0, 400.0, 40.0), 10.0);
        let (n, idx) = (slab.vertex_normals(), MeshIndex::new(&slab).unwrap());
        let t = thickness(&slab, &n, &idx);
        let interior: Vec<f32> = slab
            .positions
            .iter()
            .zip(&t)
            .filter(|(p, _)| {
                p.x > 80.0 && p.x < 320.0 && p.y > 80.0 && p.y < 320.0 && (p.z < 1.0 || p.z > 39.0)
            })
            .map(|(_, &t)| t)
            .collect();
        assert!(!interior.is_empty());
        let m = med(&interior);
        println!("slab median thickness: {m}");
        assert!((m - 40.0).abs() < 2.0, "{m}");
    }

    #[test]
    fn thickness_difference_of_identical_objects_is_zero() {
        let slab = boxy(Vec3::ZERO, Vec3::new(400.0, 400.0, 40.0), 10.0);
        let (n, idx) = (slab.vertex_normals(), MeshIndex::new(&slab).unwrap());
        let t = thickness(&slab, &n, &idx);
        let corr = signed_distances(&slab.positions, &idx);
        let diff = thickness_difference(&t, &t, &slab, &corr);
        let finite: Vec<f32> = diff.iter().copied().filter(|d| d.is_finite()).collect();
        assert!(!finite.is_empty());
        assert!(finite.iter().all(|d| d.abs() < 1e-3));
    }

    #[test]
    fn thickness_difference_propagates_nan() {
        let slab = boxy(Vec3::ZERO, Vec3::new(40.0, 40.0, 10.0), 10.0);
        let idx = MeshIndex::new(&slab).unwrap();
        let corr = signed_distances(&slab.positions, &idx);
        let n = slab.positions.len();
        let mut wt = vec![5.0f32; n];
        let ko = vec![3.0f32; n];
        wt[0] = f32::NAN;
        let d = thickness_difference(&wt, &ko, &slab, &corr);
        assert!(d[0].is_nan());
        assert!((d[1] - 2.0).abs() < 1e-6);
    }

    #[test]
    fn thickness_stats_skip_nan_and_weight_by_area() {
        let st = thickness_stats(&[10.0, f32::NAN, 30.0], &[1.0, 5.0, 3.0]);
        assert!((st.mean - 25.0).abs() < 1e-9);
        assert!(st.median > 10.0 && st.median < 30.0);
        assert!(thickness_stats(&[f32::NAN], &[1.0]).mean.is_nan());
    }

    #[test]
    #[ignore = "needs the example STL; run scripts/run-example-tests.sh"]
    fn example_thickness_matches_reviewer_measurement() {
        let p = example_stl().expect("example STL not found");
        let (mesh, _) = crate::repair::repair(&crate::stl::read_stl(&p).unwrap());
        let (n, idx) = (mesh.vertex_normals(), MeshIndex::new(&mesh).unwrap());
        let start = std::time::Instant::now();
        let t = thickness(&mesh, &n, &idx);
        let elapsed = start.elapsed();
        let st = thickness_stats(&t, &mesh.vertex_areas());
        let nan = t.iter().filter(|x| x.is_nan()).count();
        println!(
            "example: {} vertices, thickness {elapsed:?}, NaN {nan}, mean {:.2}, median {:.2}, p95 {:.2}",
            t.len(),
            st.mean,
            st.median,
            st.p95
        );
        assert!((42.0..58.0).contains(&st.median), "{}", st.median);
    }
}
