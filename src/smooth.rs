use crate::mesh::{vertex_normals, Mesh};
use glam::Vec3;

pub const DISPLAY_SMOOTH_ITERATIONS: u32 = 10;

const LAMBDA: f32 = 0.5;
const MU: f32 = -0.53;

fn neighbours(mesh: &Mesh) -> Vec<Vec<u32>> {
    let mut adj = vec![Vec::new(); mesh.positions.len()];
    for t in &mesh.triangles {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            adj[a as usize].push(b);
            adj[b as usize].push(a);
        }
    }
    for list in &mut adj {
        list.sort_unstable();
        list.dedup();
    }
    adj
}

fn umbrella_step(pos: &mut Vec<Vec3>, scratch: &mut Vec<Vec3>, adj: &[Vec<u32>], factor: f32) {
    scratch.clear();
    scratch.extend(pos.iter().zip(adj).map(|(&p, nb)| {
        if nb.is_empty() {
            return p;
        }
        let mean = nb.iter().map(|&j| pos[j as usize]).sum::<Vec3>() / nb.len() as f32;
        p + factor * (mean - p)
    }));
    std::mem::swap(pos, scratch);
}

pub struct DisplayPositions(Vec<Vec3>);

impl DisplayPositions {
    pub fn for_display(&self) -> &[Vec3] {
        &self.0
    }
}

pub struct SmoothedMesh {
    pub positions: DisplayPositions,
    pub normals: Vec<Vec3>,
}

impl SmoothedMesh {
    pub fn of(mesh: &Mesh) -> SmoothedMesh {
        let positions = smoothed(mesh, DISPLAY_SMOOTH_ITERATIONS);
        let normals = vertex_normals(positions.for_display(), &mesh.triangles);
        SmoothedMesh { positions, normals }
    }
}

pub fn smoothed(mesh: &Mesh, iterations: u32) -> DisplayPositions {
    let mut positions = mesh.positions.clone();
    if iterations == 0 || mesh.triangles.is_empty() {
        return DisplayPositions(positions);
    }
    let adj = neighbours(mesh);
    let mut scratch = Vec::with_capacity(positions.len());
    for _ in 0..iterations {
        umbrella_step(&mut positions, &mut scratch, &adj, LAMBDA);
        umbrella_step(&mut positions, &mut scratch, &adj, MU);
    }
    DisplayPositions(positions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{voxelize, GridSpec};
    use crate::surfnets::surface_nets;
    use crate::test_support::{open_top_cube, two_cubes_sharing_edge, uv_sphere};

    fn radius_std(m: &Mesh) -> f64 {
        let n = m.positions.len() as f64;
        let c = m
            .positions
            .iter()
            .map(|p| p.as_dvec3())
            .sum::<glam::DVec3>()
            / n;
        let r: Vec<f64> = m
            .positions
            .iter()
            .map(|p| (p.as_dvec3() - c).length())
            .collect();
        let mean = r.iter().sum::<f64>() / n;
        (r.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n).sqrt()
    }

    fn mean_umbrella_offset(m: &Mesh) -> f64 {
        let adj = neighbours(m);
        let total: f64 = adj
            .iter()
            .enumerate()
            .map(|(i, nb)| {
                let mean =
                    nb.iter().map(|&j| m.positions[j as usize]).sum::<Vec3>() / nb.len() as f32;
                f64::from((mean - m.positions[i]).length())
            })
            .sum();
        total / adj.len() as f64
    }

    #[test]
    fn voxel_sphere_gets_smoother_without_shrinking() {
        let s = uv_sphere(Vec3::new(0.3, -0.2, 0.1), 20.0, 64, 128);
        let b = s.bounds().unwrap();
        let spec = GridSpec::covering(b, b, 1.0).unwrap();
        let nets = surface_nets(&voxelize(&s, &spec).0);
        let out = Mesh {
            positions: smoothed(&nets, DISPLAY_SMOOTH_ITERATIONS).0,
            triangles: nets.triangles.clone(),
        };
        let (std0, std1) = (radius_std(&nets), radius_std(&out));
        let (rough0, rough1) = (mean_umbrella_offset(&nets), mean_umbrella_offset(&out));
        let (v0, v1) = (nets.signed_volume(), out.signed_volume());
        eprintln!("radius std {std0:.5} -> {std1:.5}; roughness {rough0:.5} -> {rough1:.5}");
        eprintln!(
            "volume {v0:.1} -> {v1:.1} ({:+.3} %)",
            100.0 * (v1 - v0) / v0
        );
        assert_eq!(out.positions.len(), nets.positions.len());
        const RADIUS_STD_KEPT_BY_STAIRCASE_BIAS: f64 = 0.7;
        const ROUGHNESS_KEPT: f64 = 0.4;
        assert!(
            std1 <= RADIUS_STD_KEPT_BY_STAIRCASE_BIAS * std0,
            "radius std {std0} -> {std1}"
        );
        assert!(
            rough1 <= ROUGHNESS_KEPT * rough0,
            "roughness {rough0} -> {rough1}"
        );
        assert!(((v1 - v0) / v0).abs() < 0.02, "volume {v0} -> {v1}");
    }

    #[test]
    fn open_and_nonmanifold_meshes_do_not_panic() {
        let open = open_top_cube(Vec3::ZERO, 1.0);
        let o = smoothed(&open, 10).0;
        assert_eq!(o.len(), open.positions.len());
        assert!(o.iter().all(|p| p.is_finite()));

        let nm = two_cubes_sharing_edge();
        let o = smoothed(&nm, 10).0;
        assert_eq!(o.len(), nm.positions.len());
        assert!(o.iter().all(|p| p.is_finite()));

        assert!(smoothed(&Mesh::default(), 5).0.is_empty());
        let iso = Mesh {
            positions: vec![Vec3::ONE],
            triangles: vec![],
        };
        assert_eq!(smoothed(&iso, 5).0, iso.positions);
    }

    #[test]
    fn zero_iterations_is_identity() {
        let s = uv_sphere(Vec3::ZERO, 5.0, 16, 32);
        assert_eq!(smoothed(&s, 0).0, s.positions);
    }
}
