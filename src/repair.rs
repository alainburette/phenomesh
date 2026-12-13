use crate::mesh::Mesh;
use glam::DVec3;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MeshReport {
    pub boundary_edges: usize,
    pub nonmanifold_edges: usize,
    pub holes_filled: usize,
    pub holes_unfilled: usize,
    pub flipped: bool,
}

impl MeshReport {
    pub fn closed(&self) -> bool {
        self.holes_unfilled == 0
    }
}

pub fn repair(mesh: &Mesh) -> (Mesh, MeshReport) {
    let mut report = MeshReport::default();

    let uses = undirected_edge_uses(mesh);
    report.nonmanifold_edges = uses.values().filter(|&&n| n > 2).count();

    let edges = boundary_edges(mesh, &uses);
    report.boundary_edges = edges.len();

    let mut out: HashMap<u32, Vec<usize>> = HashMap::new();
    for (i, &(a, _)) in edges.iter().enumerate() {
        out.entry(a).or_default().push(i);
    }

    let mut positions = mesh.positions.clone();
    let mut triangles = mesh.triangles.clone();
    let mut used = vec![false; edges.len()];
    for start in 0..edges.len() {
        if used[start] {
            continue;
        }
        used[start] = true;
        let origin = edges[start].0;
        let mut path = vec![start];
        let mut clean = out[&origin].len() == 1;
        let mut closed = false;
        let mut at = edges[start].1;
        loop {
            if at == origin {
                closed = true;
                break;
            }
            let Some(candidates) = out.get(&at) else {
                clean = false;
                break;
            };
            clean &= candidates.len() == 1;
            let Some(&next) = candidates.iter().find(|&&e| !used[e]) else {
                break;
            };
            used[next] = true;
            path.push(next);
            at = edges[next].1;
        }

        if !(closed && clean && path.len() >= 3) {
            report.holes_unfilled += 1;
            continue;
        }
        let sum: DVec3 = path
            .iter()
            .map(|&e| positions[edges[e].0 as usize].as_dvec3())
            .sum();
        let centre = positions.len() as u32;
        positions.push((sum / path.len() as f64).as_vec3());
        for &e in &path {
            let (a, b) = edges[e];
            triangles.push([b, a, centre]);
        }
        report.holes_filled += 1;
    }

    let mut repaired = Mesh {
        positions,
        triangles,
    };
    if repaired.signed_volume() < 0.0 {
        repaired.flip_orientation();
        report.flipped = true;
    }
    (repaired, report)
}

fn undirected_edge_uses(mesh: &Mesh) -> HashMap<(u32, u32), u32> {
    let mut uses = HashMap::with_capacity(mesh.triangles.len() * 3 / 2);
    for t in &mesh.triangles {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            *uses.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    uses
}

fn boundary_edges(mesh: &Mesh, uses: &HashMap<(u32, u32), u32>) -> Vec<(u32, u32)> {
    let mut edges = Vec::new();
    for t in &mesh.triangles {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            if uses[&(a.min(b), a.max(b))] == 1 {
                edges.push((a, b));
            }
        }
    }
    edges
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stl::read_stl;
    use crate::test_support::{
        cube, example_stl, open_top_cube, two_cubes_sharing_edge, two_open_top_cubes_sharing_edge,
    };
    use glam::Vec3;

    #[test]
    fn closed_cube_needs_nothing() {
        let (m, r) = repair(&cube(Vec3::ZERO, 1.0));
        assert_eq!((r.boundary_edges, r.holes_filled, r.flipped), (0, 0, false));
        assert!(r.closed());
        assert_eq!(m.triangles.len(), 12);
    }

    #[test]
    fn cube_missing_a_face_is_filled() {
        let (m, r) = repair(&open_top_cube(Vec3::ZERO, 1.0));
        assert_eq!((r.boundary_edges, r.holes_filled), (4, 1));
        assert!(r.closed());
        assert!((m.signed_volume() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn inside_out_cube_is_flipped() {
        let mut c = cube(Vec3::ZERO, 1.0);
        c.flip_orientation();
        let (m, r) = repair(&c);
        assert!(r.flipped);
        assert!(m.signed_volume() > 0.0);
    }

    #[test]
    fn cubes_touching_along_an_edge_report_one_nonmanifold_edge() {
        let (_, r) = repair(&two_cubes_sharing_edge());
        assert_eq!((r.nonmanifold_edges, r.boundary_edges), (1, 0));
        assert!(r.closed());
    }

    #[test]
    fn branching_boundary_is_counted_unfilled_not_panicked() {
        let (_, r) = repair(&two_open_top_cubes_sharing_edge());
        assert_eq!(r.boundary_edges, 8);
        assert_eq!(r.holes_filled, 0);
        assert_eq!(r.holes_unfilled, 2);
        assert!(!r.closed());
    }

    #[test]
    fn dead_end_boundary_chain_is_unfilled_not_panicked() {
        let two_triangles_hinged_on_edge_0_1 = Mesh {
            positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z],
            triangles: vec![[0, 1, 2], [0, 1, 3]],
        };
        let (_, r) = repair(&two_triangles_hinged_on_edge_0_1);
        assert_eq!(r.boundary_edges, 4);
        assert_eq!(r.holes_filled, 0);
        assert!(r.holes_unfilled >= 1);
        assert!(!r.closed());
    }

    #[test]
    #[ignore = "needs the example STL; run scripts/run-example-tests.sh"]
    fn example_repairs_closed() {
        let p = example_stl().expect("example STL not found");
        let (_, r) = repair(&read_stl(&p).unwrap());
        assert!(r.closed());
        assert!(!r.flipped);
    }
}
