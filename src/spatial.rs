use crate::mesh::Mesh;
use glam::Vec3;
use parry3d::query::{PointQuery, Ray, RayCast};
use parry3d::shape::TriMesh;

#[derive(Clone, Copy, Debug)]
pub struct Closest {
    pub point: Vec3,
    pub distance: f32,
    pub face: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub t: f32,
    pub face: u32,
    pub face_normal: Vec3,
}

const PARITY_RAY_DIR: Vec3 = Vec3::new(5257.0 / 1e4, 7071.0 / 1e4, 4729.0 / 1e4);

pub struct MeshIndex {
    trimesh: TriMesh,
    normals: Vec<Vec3>,
}

impl MeshIndex {
    pub fn new(mesh: &Mesh) -> anyhow::Result<MeshIndex> {
        anyhow::ensure!(!mesh.is_empty(), "cannot index an empty mesh");
        let trimesh = TriMesh::new(mesh.positions.clone(), mesh.triangles.clone())
            .map_err(|e| anyhow::anyhow!("cannot build the spatial index: {e:?}"))?;
        let normals = (0..mesh.triangles.len())
            .map(|f| mesh.face_normal(f))
            .collect();
        Ok(MeshIndex { trimesh, normals })
    }

    pub fn closest(&self, p: Vec3) -> Closest {
        let (proj, _feature) = self.trimesh.project_local_point_and_get_feature(p);
        Closest {
            point: proj.point,
            distance: (proj.point - p).length(),
            face: proj.subshape,
        }
    }

    pub fn is_inside(&self, p: Vec3) -> bool {
        let ray = Ray::new(p, PARITY_RAY_DIR.normalize());
        let mut crossings = 0usize;
        for i in self
            .trimesh
            .bvh()
            .leaves(|node| node.cast_ray(&ray, f32::MAX) < f32::MAX)
        {
            if self
                .trimesh
                .triangle(i)
                .cast_local_ray(&ray, f32::MAX, false)
                .is_some()
            {
                crossings += 1;
            }
        }
        crossings % 2 == 1
    }

    pub fn first_hit(&self, origin: Vec3, dir: Vec3, max_dir_lengths: f32) -> Option<Hit> {
        let ray = Ray::new(origin, dir);
        let hit = self
            .trimesh
            .cast_local_ray_and_get_normal(&ray, max_dir_lengths, false)?;
        let face = hit.subshape;
        Some(Hit {
            t: hit.time_of_impact,
            face,
            face_normal: self.normals[face as usize],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::cube;

    #[test]
    fn cube_inside_outside() {
        let idx = MeshIndex::new(&cube(Vec3::ZERO, 2.0)).unwrap();
        assert!(idx.is_inside(Vec3::splat(1.0)));
        assert!(!idx.is_inside(Vec3::new(3.0, 1.0, 1.0)));
        assert!(idx.is_inside(Vec3::new(1.0, 1.0, 1.999)));
    }

    #[test]
    fn inside_ignores_the_winding() {
        let mut flipped = cube(Vec3::ZERO, 2.0);
        flipped.flip_orientation();
        let mut mixed = cube(Vec3::ZERO, 2.0);
        for t in mixed.triangles.iter_mut().step_by(2) {
            t.swap(1, 2);
        }
        for m in [flipped, mixed] {
            let idx = MeshIndex::new(&m).unwrap();
            assert!(idx.is_inside(Vec3::splat(1.0)));
            assert!(!idx.is_inside(Vec3::new(3.0, 1.0, 1.0)));
        }
    }

    #[test]
    fn closest_point_on_cube() {
        let idx = MeshIndex::new(&cube(Vec3::ZERO, 2.0)).unwrap();
        let c = idx.closest(Vec3::new(3.0, 1.0, 1.0));
        assert!((c.distance - 1.0).abs() < 1e-5);
        assert!((c.point - Vec3::new(2.0, 1.0, 1.0)).length() < 1e-5);
    }

    #[test]
    fn ray_from_inside_exits_through_an_outward_face() {
        let idx = MeshIndex::new(&cube(Vec3::ZERO, 2.0)).unwrap();
        let h = idx.first_hit(Vec3::splat(1.0), Vec3::Z, 10.0).unwrap();
        assert!((h.t - 1.0).abs() < 1e-5);
        assert!(h.face_normal.dot(Vec3::Z) > 0.99);
    }

    #[test]
    fn closest_face_is_valid_at_edges_and_vertices() {
        let m = cube(Vec3::ZERO, 2.0);
        let idx = MeshIndex::new(&m).unwrap();
        for p in [Vec3::new(3.0, 3.0, 1.0), Vec3::new(3.0, 3.0, 3.0)] {
            let c = idx.closest(p);
            assert!((c.face as usize) < m.triangles.len());
            let tri = m.triangles[c.face as usize].map(|i| m.positions[i as usize]);
            let n = (tri[1] - tri[0]).cross(tri[2] - tri[0]).normalize();
            assert!((c.point - tri[0]).dot(n).abs() < 1e-5);
        }
    }

    #[test]
    fn ray_misses_and_respects_max_dir_lengths() {
        let idx = MeshIndex::new(&cube(Vec3::ZERO, 2.0)).unwrap();
        assert!(idx.first_hit(Vec3::splat(1.0), Vec3::Z, 0.5).is_none());
        assert!(idx
            .first_hit(Vec3::new(5.0, 5.0, 5.0), Vec3::Z, 10.0)
            .is_none());
    }

    #[test]
    fn parity_ray_direction_is_unchanged() {
        let d = PARITY_RAY_DIR.normalize();
        assert_eq!(
            [d.x, d.y, d.z].map(f32::to_bits),
            [0x3f06_9487, 0x3f35_04d9, 0x3ef2_2068]
        );
    }

    #[test]
    fn mesh_index_is_send_sync() {
        fn check<T: Send + Sync>() {}
        check::<MeshIndex>();
    }
}
