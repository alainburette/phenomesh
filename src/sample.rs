use crate::mesh::Mesh;
use glam::Vec3;
use std::collections::HashMap;

pub(crate) struct SplitMix64(pub(crate) u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    pub(crate) fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

pub fn sample_surface(mesh: &Mesh, n: usize, seed: u64) -> Vec<Vec3> {
    let mut cumulative = Vec::with_capacity(mesh.triangles.len());
    let mut total = 0.0f64;
    for tri in &mesh.triangles {
        let [a, b, c] = tri.map(|i| mesh.positions[i as usize]);
        total += 0.5 * f64::from((b - a).cross(c - a).length());
        cumulative.push(total);
    }
    if n == 0 || total <= 0.0 || !total.is_finite() {
        return Vec::new();
    }
    let mut rng = SplitMix64(seed);
    (0..n)
        .map(|_| {
            let target = f64::from(rng.next_f32()) * total;
            let f = cumulative
                .partition_point(|&c| c <= target)
                .min(cumulative.len() - 1);
            let [a, b, c] = mesh.triangles[f].map(|i| mesh.positions[i as usize]);
            let (u, v) = fold_to_triangle(rng.next_f32(), rng.next_f32());
            a + (b - a) * u + (c - a) * v
        })
        .collect()
}

fn fold_to_triangle(u: f32, v: f32) -> (f32, f32) {
    if u + v > 1.0 {
        (1.0 - u, 1.0 - v)
    } else {
        (u, v)
    }
}

pub fn shuffle<T>(items: &mut [T], seed: u64) {
    let mut rng = SplitMix64(seed);
    for i in (1..items.len()).rev() {
        items.swap(i, rng.below(i + 1));
    }
}

pub fn poisson_thin(points: &[Vec3], radius: f32) -> Vec<usize> {
    if radius <= 0.0 || !radius.is_finite() {
        return (0..points.len()).collect();
    }
    let cell_of = |p: Vec3| -> [i64; 3] { (p / radius).floor().to_array().map(|c| c as i64) };
    let mut grid: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    let mut kept = Vec::new();
    for (i, &p) in points.iter().enumerate() {
        if !p.is_finite() {
            continue;
        }
        let [cx, cy, cz] = cell_of(p);
        let mut free = true;
        'scan: for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if let Some(bucket) = grid.get(&[cx + dx, cy + dy, cz + dz]) {
                        if bucket.iter().any(|&j| points[j].distance(p) < radius) {
                            free = false;
                            break 'scan;
                        }
                    }
                }
            }
        }
        if free {
            grid.entry([cx, cy, cz]).or_default().push(i);
            kept.push(i);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::uv_sphere;

    #[test]
    fn samples_lie_on_the_surface_and_are_deterministic() {
        let m = uv_sphere(Vec3::ZERO, 10.0, 32, 64);
        let a = sample_surface(&m, 1000, 7);
        assert_eq!(a.len(), 1000);
        assert_eq!(a, sample_surface(&m, 1000, 7));
        assert_ne!(a, sample_surface(&m, 1000, 8));
        assert!(a.iter().all(|p| (p.length() - 10.0).abs() < 0.1));
    }

    #[test]
    fn empty_mesh_yields_no_samples() {
        assert!(sample_surface(&Mesh::default(), 10, 1).is_empty());
    }

    #[test]
    fn poisson_thinning_respects_radius() {
        let pts = sample_surface(&uv_sphere(Vec3::ZERO, 10.0, 32, 64), 5000, 1);
        let keep = poisson_thin(&pts, 2.0);
        assert!(keep.len() > 50);
        for (i, &a) in keep.iter().enumerate() {
            for &b in &keep[i + 1..] {
                assert!(pts[a].distance(pts[b]) >= 2.0);
            }
        }
    }

    #[test]
    fn shuffle_is_a_seeded_permutation() {
        let mut a: Vec<u32> = (0..100).collect();
        shuffle(&mut a, 3);
        let mut b: Vec<u32> = (0..100).collect();
        shuffle(&mut b, 3);
        assert_eq!(a, b, "deterministic");
        assert_ne!(a, (0..100).collect::<Vec<_>>(), "actually reordered");
        a.sort_unstable();
        assert_eq!(a, (0..100).collect::<Vec<_>>(), "a permutation");
        shuffle(&mut Vec::<u32>::new(), 1);
    }

    #[test]
    fn poisson_thinning_is_greedy_in_input_order() {
        let pts = [
            Vec3::ZERO,
            Vec3::new(0.5, 0.0, 0.0),
            Vec3::new(3.0, 0.0, 0.0),
        ];
        assert_eq!(poisson_thin(&pts, 1.0), vec![0, 2]);
    }
}
