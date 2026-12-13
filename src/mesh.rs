use glam::{DVec3, Vec3};
use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub positions: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
}

impl Mesh {
    pub fn from_soup(tris: &[[Vec3; 3]]) -> Mesh {
        let mut index: HashMap<[u32; 3], u32> = HashMap::with_capacity(tris.len() / 2 + 1);
        let mut positions: Vec<Vec3> = Vec::with_capacity(tris.len() / 2 + 1);
        let mut triangles: Vec<[u32; 3]> = Vec::with_capacity(tris.len());
        for tri in tris {
            let ids = tri.map(|p| {
                let key = p.to_array().map(f32::to_bits);
                *index.entry(key).or_insert_with(|| {
                    positions.push(p);
                    (positions.len() - 1) as u32
                })
            });
            if ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2] {
                triangles.push(ids);
            }
        }
        Mesh {
            positions,
            triangles,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.triangles.is_empty()
    }

    fn corners(&self, f: usize) -> [Vec3; 3] {
        self.triangles[f].map(|i| self.positions[i as usize])
    }

    pub fn face_normal(&self, f: usize) -> Vec3 {
        let [a, b, c] = self.corners(f);
        (b - a).cross(c - a).normalize_or_zero()
    }

    pub fn vertex_normals(&self) -> Vec<Vec3> {
        vertex_normals(&self.positions, &self.triangles)
    }

    pub fn vertex_areas(&self) -> Vec<f32> {
        let mut areas = vec![0.0f32; self.positions.len()];
        for (f, tri) in self.triangles.iter().enumerate() {
            let [a, b, c] = self.corners(f);
            let third = (b - a).cross(c - a).length() * 0.5 / 3.0;
            for &i in tri {
                areas[i as usize] += third;
            }
        }
        areas
    }

    fn corners_f64(&self, f: usize) -> [DVec3; 3] {
        self.corners(f).map(|p| p.as_dvec3())
    }

    pub fn signed_volume(&self) -> f64 {
        (0..self.triangles.len())
            .map(|f| {
                let [a, b, c] = self.corners_f64(f);
                a.dot(b.cross(c)) / 6.0
            })
            .sum()
    }

    pub fn area(&self) -> f64 {
        (0..self.triangles.len())
            .map(|f| {
                let [a, b, c] = self.corners_f64(f);
                (b - a).cross(c - a).length() * 0.5
            })
            .sum()
    }

    pub fn volume_centroid(&self) -> DVec3 {
        let mut weighted = DVec3::ZERO;
        let mut volume = 0.0;
        for f in 0..self.triangles.len() {
            let [a, b, c] = self.corners_f64(f);
            let v = a.dot(b.cross(c)) / 6.0;
            weighted += tet_centroid_with_origin(a, b, c) * v;
            volume += v;
        }
        if volume == 0.0 {
            DVec3::ZERO
        } else {
            weighted / volume
        }
    }

    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        span(self.positions.iter().copied())
    }

    pub fn mean_wall_thickness(&self) -> f64 {
        let area = self.area();
        if area == 0.0 {
            0.0
        } else {
            2.0 * self.signed_volume().abs() / area
        }
    }

    pub fn flip_orientation(&mut self) {
        for t in &mut self.triangles {
            t.swap(1, 2);
        }
    }

    pub fn map_positions(&self, f: impl Fn(Vec3) -> Vec3) -> Mesh {
        Mesh {
            positions: self.positions.iter().map(|&p| f(p)).collect(),
            triangles: self.triangles.clone(),
        }
    }
}

pub fn bounds_of(points: impl IntoIterator<Item = Vec3>) -> (Vec3, Vec3) {
    span(points).unwrap_or((Vec3::ZERO, Vec3::ZERO))
}

fn span(points: impl IntoIterator<Item = Vec3>) -> Option<(Vec3, Vec3)> {
    let mut it = points.into_iter();
    let first = it.next()?;
    Some(it.fold((first, first), |(lo, hi), p| (lo.min(p), hi.max(p))))
}

fn tet_centroid_with_origin(a: DVec3, b: DVec3, c: DVec3) -> DVec3 {
    (a + b + c) * 0.25
}

pub fn vertex_normals(positions: &[Vec3], triangles: &[[u32; 3]]) -> Vec<Vec3> {
    let mut sums = vec![Vec3::ZERO; positions.len()];
    for tri in triangles {
        let [a, b, c] = tri.map(|i| positions[i as usize]);
        let n = (b - a).cross(c - a);
        for &i in tri {
            sums[i as usize] += n;
        }
    }
    sums.into_iter().map(Vec3::normalize_or_zero).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::cube;

    #[test]
    fn welding_a_cube_soup_gives_8_vertices_12_triangles() {
        let c = cube(Vec3::ZERO, 1.0);
        let soup: Vec<[Vec3; 3]> = c
            .triangles
            .iter()
            .map(|t| t.map(|i| c.positions[i as usize]))
            .collect();
        let m = Mesh::from_soup(&soup);
        assert_eq!((m.positions.len(), m.triangles.len()), (8, 12));
    }

    #[test]
    fn unit_cube_measures() {
        let m = cube(Vec3::ZERO, 1.0);
        assert!((m.signed_volume() - 1.0).abs() < 1e-9);
        assert!((m.area() - 6.0).abs() < 1e-9);
        assert!((m.volume_centroid() - DVec3::splat(0.5)).length() < 1e-9);
        assert!((m.mean_wall_thickness() - 1.0 / 3.0).abs() < 1e-9);
        assert!((m.vertex_areas().iter().sum::<f32>() - 6.0).abs() < 1e-4);
    }

    #[test]
    fn flipping_negates_volume() {
        let mut m = cube(Vec3::ZERO, 2.0);
        m.flip_orientation();
        assert!((m.signed_volume() + 8.0).abs() < 1e-9);
    }

    #[test]
    fn from_soup_drops_degenerate_triangles() {
        let a = Vec3::ZERO;
        let b = Vec3::X;
        let c = Vec3::Y;
        let m = Mesh::from_soup(&[[a, b, c], [a, a, c], [b, c, b]]);
        assert_eq!((m.positions.len(), m.triangles.len()), (3, 1));
    }

    #[test]
    fn cube_normals_point_outward() {
        let m = cube(Vec3::ZERO, 1.0);
        let centre = Vec3::splat(0.5);
        for f in 0..m.triangles.len() {
            let [a, b, c] = m.triangles[f].map(|i| m.positions[i as usize]);
            let outward = (a + b + c) / 3.0 - centre;
            assert!(m.face_normal(f).dot(outward) > 0.0);
            assert!((m.face_normal(f).length() - 1.0).abs() < 1e-6);
        }
        for (n, p) in m.vertex_normals().iter().zip(&m.positions) {
            assert!((n.length() - 1.0).abs() < 1e-6);
            assert!(n.dot(*p - centre) > 0.0);
        }
    }

    #[test]
    fn bounds_and_map_positions() {
        let m = cube(Vec3::new(1.0, 2.0, 3.0), 2.0);
        assert_eq!(
            m.bounds(),
            Some((Vec3::new(1.0, 2.0, 3.0), Vec3::new(3.0, 4.0, 5.0)))
        );
        let shifted = m.map_positions(|p| p + Vec3::X);
        assert_eq!(shifted.bounds().unwrap().0, Vec3::new(2.0, 2.0, 3.0));
        assert_eq!(shifted.triangles, m.triangles);
        assert_eq!(Mesh::default().bounds(), None);
        let points_only = Mesh {
            positions: vec![Vec3::X, Vec3::Y],
            triangles: Vec::new(),
        };
        assert!(points_only.is_empty());
        assert_eq!(
            points_only.bounds(),
            Some((Vec3::ZERO, Vec3::new(1.0, 1.0, 0.0)))
        );
    }

    #[test]
    fn an_empty_mesh_measures_zero() {
        let m = Mesh::default();
        assert_eq!(m.volume_centroid(), DVec3::ZERO);
        assert_eq!(m.mean_wall_thickness(), 0.0);
        assert_eq!(bounds_of(std::iter::empty()), (Vec3::ZERO, Vec3::ZERO));
    }
}
