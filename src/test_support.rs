use crate::mesh::Mesh;
use glam::Vec3;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

pub fn example_stl() -> Option<PathBuf> {
    let path = match std::env::var_os("PHENOMESH_EXAMPLE") {
        Some(p) => PathBuf::from(p),
        None => PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("8_AutoF_Topro_NeurF_0point8_filtered.ome_object-7836.stl"),
    };
    path.is_file().then_some(path)
}

pub fn example_obj() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("PHENOMESH_EXAMPLE_OBJ")?);
    path.is_file().then_some(path)
}

pub fn example_pair() -> Option<(PathBuf, PathBuf)> {
    let wt = match std::env::var_os("PHENOMESH_PAIR_WT") {
        Some(p) => Some(PathBuf::from(p)).filter(|p| p.is_file()),
        None => example_stl(),
    }?;
    let ko = PathBuf::from(std::env::var_os("PHENOMESH_PAIR_KO")?);
    ko.is_file().then_some((wt, ko))
}

pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "phenomesh-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl std::ops::Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

pub fn cube(min: Vec3, size: f32) -> Mesh {
    let mut m = open_top_cube(min, size);
    m.triangles.extend(fan(PLUS_Z_QUAD.0));
    m
}

pub const BOX_QUADS: [([u32; 4], Vec3); 6] = [
    ([0, 4, 6, 2], Vec3::NEG_X),
    ([1, 3, 7, 5], Vec3::X),
    ([0, 1, 5, 4], Vec3::NEG_Y),
    ([2, 6, 7, 3], Vec3::Y),
    ([0, 2, 3, 1], Vec3::NEG_Z),
    PLUS_Z_QUAD,
];

const PLUS_Z_QUAD: ([u32; 4], Vec3) = ([4, 5, 7, 6], Vec3::Z);

pub fn fan([a, b, c, d]: [u32; 4]) -> [[u32; 3]; 2] {
    [[a, b, c], [a, c, d]]
}

pub fn open_top_cube(min: Vec3, size: f32) -> Mesh {
    let positions = (0..8u32)
        .map(|i| {
            min + size * Vec3::new((i & 1) as f32, ((i >> 1) & 1) as f32, ((i >> 2) & 1) as f32)
        })
        .collect();
    let triangles = BOX_QUADS
        .iter()
        .filter(|&&quad| quad != PLUS_Z_QUAD)
        .flat_map(|&(quad, _)| fan(quad))
        .collect();
    Mesh {
        positions,
        triangles,
    }
}

pub fn two_cubes_sharing_edge() -> Mesh {
    welded(&[cube(Vec3::ZERO, 1.0), cube(Vec3::new(1.0, 1.0, 0.0), 1.0)])
}

pub fn two_open_top_cubes_sharing_edge() -> Mesh {
    welded(&[
        open_top_cube(Vec3::ZERO, 1.0),
        open_top_cube(Vec3::new(1.0, 1.0, 0.0), 1.0),
    ])
}

fn welded(meshes: &[Mesh]) -> Mesh {
    let soup: Vec<[Vec3; 3]> = meshes
        .iter()
        .flat_map(|m| {
            m.triangles
                .iter()
                .map(|t| t.map(|i| m.positions[i as usize]))
        })
        .collect();
    Mesh::from_soup(&soup)
}

pub fn uv_sphere(center: Vec3, r: f32, lat_bands: u32, lon_segments: u32) -> Mesh {
    assert!(
        lat_bands >= 2 && lon_segments >= 3,
        "uv_sphere needs lat_bands >= 2, lon_segments >= 3"
    );
    let mut positions = vec![center + Vec3::new(0.0, 0.0, r)];
    for k in 1..lat_bands {
        let theta = std::f32::consts::PI * k as f32 / lat_bands as f32;
        for j in 0..lon_segments {
            let phi = std::f32::consts::TAU * j as f32 / lon_segments as f32;
            positions.push(
                center
                    + r * Vec3::new(
                        theta.sin() * phi.cos(),
                        theta.sin() * phi.sin(),
                        theta.cos(),
                    ),
            );
        }
    }
    positions.push(center - Vec3::new(0.0, 0.0, r));

    let south = (positions.len() - 1) as u32;
    let ring = |k: u32, j: u32| 1 + (k - 1) * lon_segments + (j % lon_segments);
    let mut triangles = Vec::new();
    for j in 0..lon_segments {
        triangles.push([0, ring(1, j), ring(1, j + 1)]);
    }
    for k in 1..lat_bands - 1 {
        for j in 0..lon_segments {
            let (a, b) = (ring(k, j), ring(k, j + 1));
            let (c, d) = (ring(k + 1, j), ring(k + 1, j + 1));
            triangles.push([a, c, b]);
            triangles.push([b, c, d]);
        }
    }
    for j in 0..lon_segments {
        triangles.push([south, ring(lat_bands - 1, j + 1), ring(lat_bands - 1, j)]);
    }
    Mesh {
        positions,
        triangles,
    }
}

pub fn boxy(min: Vec3, max: Vec3, max_edge: f32) -> Mesh {
    let side = max_edge / std::f32::consts::SQRT_2;
    let axes: [Vec<f32>; 3] = std::array::from_fn(|a| {
        let n = (((max[a] - min[a]) / side).ceil() as usize).max(1);
        (0..=n)
            .map(|i| {
                if i == n {
                    max[a]
                } else {
                    min[a] + (max[a] - min[a]) * i as f32 / n as f32
                }
            })
            .collect()
    });

    let mut soup: Vec<[Vec3; 3]> = Vec::new();
    for a in 0..3 {
        let (u, v) = ((a + 1) % 3, (a + 2) % 3);
        for upper in [false, true] {
            let fixed = if upper { max[a] } else { min[a] };
            let point = |i: usize, j: usize| {
                let mut p = [0.0f32; 3];
                p[a] = fixed;
                p[u] = axes[u][i];
                p[v] = axes[v][j];
                Vec3::from_array(p)
            };
            for i in 0..axes[u].len() - 1 {
                for j in 0..axes[v].len() - 1 {
                    let (p00, p10) = (point(i, j), point(i + 1, j));
                    let (p11, p01) = (point(i + 1, j + 1), point(i, j + 1));
                    if upper {
                        soup.push([p00, p10, p11]);
                        soup.push([p00, p11, p01]);
                    } else {
                        soup.push([p00, p11, p10]);
                        soup.push([p00, p01, p11]);
                    }
                }
            }
        }
    }
    Mesh::from_soup(&soup)
}

pub fn lumpy(center: Vec3) -> Mesh {
    let bump_dir = Vec3::ONE.normalize();
    let radii = Vec3::new(30.0, 20.0, 10.0);
    uv_sphere(Vec3::ZERO, 1.0, 48, 96).map_positions(|d| {
        let bump = 1.0 + 0.3 * (-(d - bump_dir).length_squared() / 0.1).exp();
        center + radii * d * bump
    })
}

pub fn write_sphere(dir: &Path, name: &str, center: Vec3, r: f32) -> PathBuf {
    let path = dir.join(name);
    crate::stl::write_stl_binary(&path, &uv_sphere(center, r, 24, 48)).unwrap();
    path
}

pub fn tetra(min: Vec3, size: f32) -> Mesh {
    Mesh {
        positions: vec![
            min,
            min + Vec3::new(size, 0.0, 0.0),
            min + Vec3::new(0.0, size, 0.0),
            min + Vec3::new(0.0, 0.0, size),
        ],
        triangles: vec![[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]],
    }
}

pub fn write_pleiad_obj(dir: &Path, name: &str, parts: &[(&str, Mesh)]) -> PathBuf {
    use std::fmt::Write as _;
    let mut s = String::from("# test export\n");
    let mut base = 0;
    for (part, mesh) in parts {
        writeln!(s, "o {part}").unwrap();
        for p in &mesh.positions {
            writeln!(s, "v {} {} {}", p.x, p.y, p.z).unwrap();
        }
        for t in &mesh.triangles {
            let [a, b, c] = t.map(|i| base + i as usize + 1);
            writeln!(s, "f {a} {b} {c}").unwrap();
        }
        base += mesh.positions.len();
    }
    let path = dir.join(name);
    std::fs::write(&path, s).unwrap();
    path
}

pub fn write_scene(dir: &Path, atlas: &str) {
    let json = format!(
        r#"{{"schema": "pleiad.anatomy3d.scene/v1", "atlas_identity": "{atlas}",
            "node_ids": [8, 997], "sample_dirs": ["/data/{atlas}"]}}"#
    );
    std::fs::write(dir.join("scene.json"), json).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn assert_closed_and_consistent(m: &Mesh) {
        let mut edges: HashMap<(u32, u32), u32> = HashMap::new();
        for t in &m.triangles {
            for k in 0..3 {
                *edges.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        for (&(a, b), &n) in &edges {
            assert_eq!(n, 1, "directed edge {a}->{b} used {n} times");
            assert_eq!(edges.get(&(b, a)), Some(&1), "edge {a}->{b} has no mate");
        }
    }

    #[test]
    fn open_top_cube_is_the_closed_cube_without_its_plus_z_face() {
        let c = cube(Vec3::ZERO, 1.0);
        assert_closed_and_consistent(&c);
        let open = open_top_cube(Vec3::ZERO, 1.0);
        assert_eq!(open.positions, c.positions);
        assert!(open.triangles.iter().all(|t| c.triangles.contains(t)));
        let missing: Vec<&[u32; 3]> = c
            .triangles
            .iter()
            .filter(|t| !open.triangles.contains(t))
            .collect();
        assert_eq!(missing.len(), 2);
        for t in missing {
            for &i in t {
                assert_eq!(c.positions[i as usize].z, 1.0);
            }
        }
    }

    #[test]
    fn sphere_is_closed_outward_and_close_to_analytic() {
        let m = uv_sphere(Vec3::new(1.0, 2.0, 3.0), 2.0, 24, 48);
        assert_closed_and_consistent(&m);
        let exact = 4.0 / 3.0 * std::f64::consts::PI * 8.0;
        assert!(m.signed_volume() > 0.0);
        assert!((m.signed_volume() / exact - 1.0).abs() < 0.01);
    }

    #[test]
    fn boxy_is_closed_exact_and_respects_max_edge() {
        let (lo, hi) = (Vec3::new(-1.0, 0.0, 2.0), Vec3::new(4.0, 3.0, 3.5));
        let m = boxy(lo, hi, 0.7);
        assert_closed_and_consistent(&m);
        let size = hi - lo;
        assert!((m.signed_volume() - f64::from(size.x * size.y * size.z)).abs() < 1e-3);
        assert_eq!(m.bounds().unwrap(), (lo, hi));
        for t in &m.triangles {
            for k in 0..3 {
                let e = m.positions[t[k] as usize] - m.positions[t[(k + 1) % 3] as usize];
                assert!(e.length() <= 0.7 + 1e-5);
            }
        }
    }

    #[test]
    fn lumpy_is_closed_positive_and_asymmetric() {
        let m = lumpy(Vec3::new(5.0, 0.0, 0.0));
        assert_closed_and_consistent(&m);
        assert!(m.signed_volume() > 0.0);
        let c = m.volume_centroid();
        assert!((c - glam::DVec3::new(5.0, 0.0, 0.0)).length() > 0.1);
    }
}
