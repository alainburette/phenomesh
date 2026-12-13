use crate::flow::{solve_flow_with_budget, Cancelled, FlowField, FlowOutcome};
use crate::grid::Occupancy;
use crate::mesh::Mesh;
use crate::sample::{poisson_thin, shuffle};
use crate::smooth::SmoothedMesh;
use crate::spatial::MeshIndex;
use crate::surfnets::surface_nets;
use glam::Vec3;
use rayon::prelude::*;
use std::sync::Arc;

const GLYPH_SEED: u64 = 0x474C_5950_4853;

const CROSS_SEED: u64 = 0x4352_4F53_5345;
const _: () = assert!(CROSS_SEED != GLYPH_SEED);

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Shared = 0,
    Wt = 1,
    Ko = 2,
}

impl Owner {
    pub fn animal(self) -> Option<Animal> {
        match self {
            Owner::Shared => None,
            Owner::Wt => Some(Animal::Wt),
            Owner::Ko => Some(Animal::Ko),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Animal {
    Wt,
    Ko,
}

impl Animal {
    pub fn other(self) -> Animal {
        match self {
            Animal::Wt => Animal::Ko,
            Animal::Ko => Animal::Wt,
        }
    }
}

impl From<Animal> for Owner {
    fn from(animal: Animal) -> Owner {
        match animal {
            Animal::Wt => Owner::Wt,
            Animal::Ko => Owner::Ko,
        }
    }
}

pub const MAX_GAP_IN_WALLS: f64 = 10.0;

pub fn default_max_gap(wt_wall: f64) -> f32 {
    (3.0 * wt_wall) as f32
}

pub const CURVE_ARC_PER_GAP: f32 = 2.0;

pub fn max_trace_arc(wt_wall: f64) -> f32 {
    (f64::from(CURVE_ARC_PER_GAP) * MAX_GAP_IN_WALLS * wt_wall) as f32
}

#[derive(Clone, Debug)]
pub struct UnionSurface {
    mesh: Mesh,
    normals: Vec<Vec3>,
    owners: Vec<Owner>,
}

impl UnionSurface {
    pub fn new(mesh: Mesh, owners: Vec<Owner>) -> Option<UnionSurface> {
        let normals = mesh.vertex_normals();
        UnionSurface::from_parts(mesh, normals, owners)
    }

    fn from_parts(mesh: Mesh, normals: Vec<Vec3>, owners: Vec<Owner>) -> Option<UnionSurface> {
        let n = mesh.positions.len();
        (normals.len() == n && owners.len() == n).then_some(UnionSurface {
            mesh,
            normals,
            owners,
        })
    }

    pub fn mesh(&self) -> &Mesh {
        &self.mesh
    }

    pub fn normals(&self) -> &[Vec3] {
        &self.normals
    }

    pub fn owners(&self) -> &[Owner] {
        &self.owners
    }

    pub fn is_empty(&self) -> bool {
        self.mesh.is_empty()
    }

    pub fn shown(&self) -> ShownUnion<'_> {
        ShownUnion {
            positions: &self.mesh.positions,
            normals: &self.normals,
            owners: &self.owners,
        }
    }

    pub fn smoothed(&self) -> SmoothedUnion {
        let mesh = SmoothedMesh::of(&self.mesh);
        debug_assert_eq!(mesh.positions.for_display().len(), self.owners.len());
        debug_assert_eq!(mesh.normals.len(), self.owners.len());
        SmoothedUnion {
            mesh,
            owners: self.owners.clone(),
        }
    }

    fn clean_owner_islands(&mut self, min_area: f32) -> usize {
        self.clean_owner_islands_with(min_area, MAX_ISLAND_PASSES)
    }

    fn clean_owner_islands_with(&mut self, min_area: f32, max_passes: usize) -> usize {
        if min_area.is_nan() || min_area <= 0.0 {
            return 0;
        }
        let union = &self.mesh;
        let owners = &mut self.owners;
        let areas = union.vertex_areas();
        let mut changing_passes = 0;
        while changing_passes < max_passes && island_pass(union, owners, &areas, min_area) {
            changing_passes += 1;
        }
        changing_passes
    }
}

pub struct SmoothedUnion {
    mesh: SmoothedMesh,
    owners: Vec<Owner>,
}

impl SmoothedUnion {
    pub fn mesh(&self) -> &SmoothedMesh {
        &self.mesh
    }

    pub fn shown(&self) -> ShownUnion<'_> {
        ShownUnion {
            positions: self.mesh.positions.for_display(),
            normals: &self.mesh.normals,
            owners: &self.owners,
        }
    }
}

#[derive(Clone, Copy)]
pub struct ShownUnion<'a> {
    positions: &'a [Vec3],
    normals: &'a [Vec3],
    owners: &'a [Owner],
}

#[derive(Clone, Debug)]
pub struct NestedSurfaces {
    pub intersection: Mesh,
    pub union: UnionSurface,
    pub flow: Arc<FlowOutcome>,
    pub max_arc: f32,
}

pub struct NestedBuild {
    pub surfaces: NestedSurfaces,
    pub seeds: Vec<SeedGlyph>,
}

#[derive(Clone, Debug)]
pub struct SeedGlyph {
    pub owner: Animal,
    pub curve: Option<Curve>,
    pub straight: StraightLine,
}

#[derive(Clone, Debug)]
pub struct Curve {
    pub points: Vec<Vec3>,
    pub arc_len: f32,
    pub chord: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StraightLine {
    pub from: Vec3,
    pub to: Vec3,
    pub length: f32,
}

#[derive(Clone, Debug)]
pub struct Strand {
    pub points: Vec<Vec3>,
    pub colour: Animal,
    pub curved: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct NestedParams {
    pub glyph_spacing: f32,
    pub max_arc: f32,
    pub max_flow_cells: usize,
}

pub fn build_nested(
    wt_occ: &Occupancy,
    ko_occ: &Occupancy,
    wt_idx: &MeshIndex,
    ko_aligned_idx: &MeshIndex,
    params: NestedParams,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<NestedBuild, Cancelled> {
    let go_on = || if cancelled() { Err(Cancelled) } else { Ok(()) };
    let NestedMeshes {
        intersection,
        union,
    } = nested_meshes(wt_occ, ko_occ, cancelled)?;
    let mut union = label_union(&intersection, union, wt_occ, ko_occ, cancelled)?;
    go_on()?;
    union.clean_owner_islands(min_island_area(wt_occ.spec.voxel));
    go_on()?;
    let flow = solve_flow_with_budget(wt_occ, ko_occ, cancelled, params.max_flow_cells)?;
    go_on()?;
    let seeds = seed_glyphs(
        &union,
        match &flow {
            FlowOutcome::Ready(f) => Some(f),
            FlowOutcome::Unavailable(_) => None,
        },
        wt_idx,
        ko_aligned_idx,
        params.glyph_spacing,
        params.max_arc,
    );
    go_on()?;
    Ok(NestedBuild {
        surfaces: NestedSurfaces {
            intersection,
            union,
            flow: Arc::new(flow),
            max_arc: params.max_arc,
        },
        seeds,
    })
}

pub struct NestedMeshes {
    pub intersection: Mesh,
    pub union: Mesh,
}

pub fn nested_meshes(
    wt_occ: &Occupancy,
    ko_occ: &Occupancy,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<NestedMeshes, Cancelled> {
    let go_on = || if cancelled() { Err(Cancelled) } else { Ok(()) };
    go_on()?;
    let both = wt_occ.and(ko_occ);
    go_on()?;
    let intersection = surface_nets(&both);
    drop(both);
    go_on()?;
    let either = wt_occ.or(ko_occ);
    go_on()?;
    let union = surface_nets(&either);
    drop(either);
    go_on()?;
    Ok(NestedMeshes {
        intersection,
        union,
    })
}

fn label_union(
    intersection: &Mesh,
    union: Mesh,
    wt_occ: &Occupancy,
    ko_occ: &Occupancy,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<UnionSurface, Cancelled> {
    let normals = union.vertex_normals();
    let owners = union_owners(intersection, &union, &normals, wt_occ, ko_occ, cancelled)?;
    Ok(UnionSurface::from_parts(union, normals, owners)
        .expect("one owner per union vertex: they are labelled vertex by vertex"))
}

fn union_owners(
    intersection: &Mesh,
    union: &Mesh,
    normals: &[Vec3],
    wt_occ: &Occupancy,
    ko_occ: &Occupancy,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<Owner>, Cancelled> {
    let voxel = wt_occ.spec.voxel;
    let inter_idx = if intersection.is_empty() {
        None
    } else {
        match MeshIndex::new(intersection) {
            Ok(i) => Some(i),
            Err(e) => {
                log::warn!("intersection surface cannot be indexed: {e}");
                None
            }
        }
    };
    if cancelled() {
        return Err(Cancelled);
    }
    let wt_only = wt_occ.and_not(ko_occ);
    if cancelled() {
        return Err(Cancelled);
    }
    let ko_only = ko_occ.and_not(wt_occ);
    if cancelled() {
        return Err(Cancelled);
    }
    union
        .positions
        .par_iter()
        .zip(normals.par_iter())
        .map(|(&p, &n)| {
            if cancelled() {
                return Err(Cancelled);
            }
            if inter_idx
                .as_ref()
                .is_some_and(|i| i.closest(p).distance <= 0.5 * voxel)
            {
                return Ok(Owner::Shared);
            }
            let probe = p - n * (0.5 * voxel);
            Ok(if wt_only.contains_point(probe) {
                Owner::Wt
            } else if ko_only.contains_point(probe) {
                Owner::Ko
            } else {
                Owner::Shared
            })
        })
        .collect()
}

pub const MAX_ISLAND_PASSES: usize = 5;

pub fn min_island_area(voxel: f32) -> f32 {
    (3.0 * voxel).powi(2)
}

fn find_root(parent: &mut [u32], mut v: u32) -> u32 {
    while parent[v as usize] != v {
        let up = parent[parent[v as usize] as usize];
        parent[v as usize] = up;
        v = up;
    }
    v
}

fn edges(union: &Mesh) -> impl Iterator<Item = (u32, u32)> + '_ {
    union
        .triangles
        .iter()
        .flat_map(|&[a, b, c]| [(a, b), (b, c), (c, a)])
}

fn owner_patches(union: &Mesh, owners: &[Owner]) -> Vec<u32> {
    let n = owners.len();
    let mut parent: Vec<u32> = (0..n as u32).collect();
    for (a, b) in edges(union) {
        if owners[a as usize] == owners[b as usize] {
            let (ra, rb) = (find_root(&mut parent, a), find_root(&mut parent, b));
            if ra != rb {
                parent[ra.max(rb) as usize] = ra.min(rb);
            }
        }
    }
    (0..n as u32).map(|v| find_root(&mut parent, v)).collect()
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Border {
    patch: u32,
    outside_vertex: u32,
}

fn small_patch_borders(
    union: &Mesh,
    owners: &[Owner],
    patch: &[u32],
    small: impl Fn(u32) -> bool,
) -> Vec<Border> {
    let mut borders = Vec::new();
    for (a, b) in edges(union) {
        if owners[a as usize] != owners[b as usize] {
            for (inner, outer) in [(a, b), (b, a)] {
                let p = patch[inner as usize];
                if small(p) {
                    borders.push(Border {
                        patch: p,
                        outside_vertex: outer,
                    });
                }
            }
        }
    }
    borders.sort_unstable();
    borders.dedup();
    borders
}

fn island_pass(union: &Mesh, owners: &mut [Owner], areas: &[f32], min_area: f32) -> bool {
    let n = owners.len();
    let patch = owner_patches(union, owners);
    let mut area = vec![0.0f64; n];
    for (v, &p) in patch.iter().enumerate() {
        area[p as usize] += f64::from(areas[v]);
    }
    let borders = small_patch_borders(union, owners, &patch, |p| {
        area[p as usize] < f64::from(min_area)
    });
    let mut islands: Vec<&[Border]> = borders.chunk_by(|x, y| x.patch == y.patch).collect();
    islands.sort_by(|x, y| {
        area[x[0].patch as usize]
            .total_cmp(&area[y[0].patch as usize])
            .then(x[0].patch.cmp(&y[0].patch))
    });

    let mut next_to_relabelled = vec![false; n];
    let mut relabel: Vec<Option<Owner>> = vec![None; n];
    let mut changed = false;
    for island in islands {
        let p = island[0].patch;
        if next_to_relabelled[p as usize] {
            continue;
        }
        let mut votes = [0usize; 3];
        for b in island {
            votes[owners[b.outside_vertex as usize] as usize] += 1;
        }
        let best = votes.iter().copied().max().unwrap_or(0);
        let winners: Vec<Owner> = [Owner::Shared, Owner::Wt, Owner::Ko]
            .into_iter()
            .filter(|&o| votes[o as usize] == best)
            .collect();
        let new = if winners.len() == 1 {
            winners[0]
        } else {
            Owner::Shared
        };
        if new == owners[p as usize] {
            continue;
        }
        relabel[p as usize] = Some(new);
        changed = true;
        for b in island {
            next_to_relabelled[patch[b.outside_vertex as usize] as usize] = true;
        }
    }
    if changed {
        for (o, &p) in owners.iter_mut().zip(&patch) {
            if let Some(new) = relabel[p as usize] {
                *o = new;
            }
        }
    }
    changed
}

pub fn seed_glyphs(
    union: &UnionSurface,
    flow: Option<&FlowField>,
    wt_idx: &MeshIndex,
    ko_aligned_idx: &MeshIndex,
    spacing: f32,
    max_arc: f32,
) -> Vec<SeedGlyph> {
    let (positions, owners) = (&union.mesh.positions, &union.owners);
    let candidates: Vec<usize> = (0..positions.len())
        .filter(|&i| owners[i] != Owner::Shared)
        .collect();
    let kept = blue_noise_subset(candidates, positions, spacing, GLYPH_SEED);
    kept.par_iter()
        .filter_map(|&i| {
            let from = positions[i];
            let owner = owners[i].animal()?;
            let other = match owner {
                Animal::Wt => ko_aligned_idx,
                Animal::Ko => wt_idx,
            };
            let to = other.closest(from).point;
            let curve = flow
                .and_then(|f| f.trace(from, max_arc))
                .filter(|line| line.len() >= 2)
                .map(|points| {
                    let arc_len: f32 = points.windows(2).map(|w| w[0].distance(w[1])).sum();
                    let end = points[points.len() - 1];
                    Curve {
                        chord: from.distance(end),
                        arc_len,
                        points,
                    }
                });
            Some(SeedGlyph {
                owner,
                curve,
                straight: StraightLine {
                    from,
                    to,
                    length: from.distance(to),
                },
            })
        })
        .collect()
}

pub fn select_strands(seeds: &[SeedGlyph], max_gap: f32) -> Vec<Strand> {
    seeds
        .iter()
        .filter_map(|s| {
            if let Some(curve) = &s.curve {
                if curve.chord <= max_gap && curve.arc_len <= CURVE_ARC_PER_GAP * max_gap {
                    return Some(Strand {
                        points: curve.points.clone(),
                        colour: s.owner,
                        curved: true,
                    });
                }
            }
            let StraightLine { from, to, length } = s.straight;
            (length <= max_gap).then(|| Strand {
                points: vec![from, to],
                colour: s.owner,
                curved: false,
            })
        })
        .collect()
}

pub const CROSS_LIFT_VOXELS: f32 = 0.25;

pub fn cross_marks(union: ShownUnion<'_>, spacing: f32, size: f32, lift: f32) -> Vec<Strand> {
    let ShownUnion {
        positions,
        normals,
        owners,
    } = union;
    let candidates: Vec<usize> = (0..positions.len())
        .filter(|&i| owners[i] != Owner::Shared && normals[i].length_squared() > 0.5)
        .collect();
    let half = 0.5 * size;
    let mut strands = Vec::new();
    let kept = blue_noise_subset(candidates, positions, spacing, CROSS_SEED);
    for (i, patch) in kept
        .into_iter()
        .filter_map(|i| Some((i, owners[i].animal()?)))
    {
        let normal = normals[i].normalize();
        let centre = positions[i] + normal * lift;
        for t in tangent_pair(normal) {
            strands.push(Strand {
                points: vec![centre - t * half, centre + t * half],
                colour: patch.other(),
                curved: false,
            });
        }
    }
    strands
}

fn blue_noise_subset(
    mut candidates: Vec<usize>,
    positions: &[Vec3],
    spacing: f32,
    seed: u64,
) -> Vec<usize> {
    shuffle(&mut candidates, seed);
    let points: Vec<Vec3> = candidates.iter().map(|&i| positions[i]).collect();
    poisson_thin(&points, spacing)
        .into_iter()
        .map(|k| candidates[k])
        .collect()
}

fn tangent_pair(normal: Vec3) -> [Vec3; 2] {
    let a = normal.abs();
    let least_aligned_axis = if a.x <= a.y && a.x <= a.z {
        Vec3::X
    } else if a.y <= a.z {
        Vec3::Y
    } else {
        Vec3::Z
    };
    let t1 = normal.cross(least_aligned_axis).normalize();
    [t1, normal.cross(t1)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::{solve_flow, MAX_FLOW_CELLS};
    use crate::grid::{voxelize, GridSpec};
    use crate::mesh::vertex_normals;
    use crate::smooth::smoothed;
    use crate::test_support::{boxy, cube, uv_sphere};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    fn raster_lattice(n: u32, z: f32) -> Mesh {
        let positions = (0..n)
            .flat_map(|j| (0..n).map(move |i| Vec3::new(i as f32, j as f32, z)))
            .collect();
        let at = |i: u32, j: u32| j * n + i;
        let triangles = (0..n - 1)
            .flat_map(|j| {
                (0..n - 1).flat_map(move |i| {
                    [
                        [at(i, j), at(i + 1, j), at(i + 1, j + 1)],
                        [at(i, j), at(i + 1, j + 1), at(i, j + 1)],
                    ]
                })
            })
            .collect();
        Mesh {
            positions,
            triangles,
        }
    }

    #[test]
    fn glyphs_on_a_grid_aligned_patch_form_no_axis_aligned_lattice() {
        let patch = raster_lattice(120, 0.0);
        let other = MeshIndex::new(&raster_lattice(120, 3.0)).unwrap();
        let own = MeshIndex::new(&patch).unwrap();
        let owners = vec![Owner::Wt; patch.positions.len()];
        let patch = UnionSurface::new(patch, owners).unwrap();
        let glyphs = seed_glyphs(&patch, None, &own, &other, 5.0, 10.0);
        assert!(glyphs.len() > 200, "{} glyphs", glyphs.len());
        let axis_aligned = glyphs
            .iter()
            .filter(|g| {
                let nearest = glyphs
                    .iter()
                    .filter(|h| h.straight.from != g.straight.from)
                    .min_by(|a, b| {
                        a.straight
                            .from
                            .distance_squared(g.straight.from)
                            .total_cmp(&b.straight.from.distance_squared(g.straight.from))
                    })
                    .unwrap();
                let d = (nearest.straight.from - g.straight.from).normalize();
                d.x.abs().max(d.y.abs()) > 5f32.to_radians().cos()
            })
            .count();
        let fraction = axis_aligned as f64 / glyphs.len() as f64;
        println!(
            "{} glyphs, {fraction:.3} with an axis-aligned nearest neighbour",
            glyphs.len()
        );
        assert!(fraction < 0.5, "axis-aligned fraction {fraction:.3}");
        assert!(glyphs.iter().all(|g| (g.straight.length - 3.0).abs() < 1e-3
            && (g.straight.from.distance(g.straight.to) - 3.0).abs() < 1e-3
            && g.owner == Animal::Wt
            && g.curve.is_none()));
    }

    fn sphere_pair(voxel: f32) -> (Occupancy, Occupancy, MeshIndex, MeshIndex) {
        let a = uv_sphere(Vec3::ZERO, 20.0, 48, 96);
        let b = uv_sphere(Vec3::new(6.0, 0.0, 0.0), 20.0, 48, 96);
        let spec = GridSpec::covering(a.bounds().unwrap(), b.bounds().unwrap(), voxel).unwrap();
        let (oa, _) = voxelize(&a, &spec);
        let (ob, _) = voxelize(&b, &spec);
        (
            oa,
            ob,
            MeshIndex::new(&a).unwrap(),
            MeshIndex::new(&b).unwrap(),
        )
    }

    #[test]
    fn a_cancelled_nested_build_stops_promptly() {
        let (oa, ob, ia, ib) = sphere_pair(0.25);
        let params = NestedParams {
            glyph_spacing: 2.0,
            max_arc: 10.0,
            max_flow_cells: MAX_FLOW_CELLS,
        };
        let build = |cancelled: &(dyn Fn() -> bool + Sync)| {
            build_nested(&oa, &ob, &ia, &ib, params, cancelled)
        };
        let start = Instant::now();
        let full = build(&|| false).unwrap();
        let t_full = start.elapsed();
        assert!(!full.surfaces.intersection.is_empty() && !full.seeds.is_empty());

        let start = Instant::now();
        assert!(build(&|| true).is_err());
        let t_cancelled = start.elapsed();
        println!("full build {t_full:?}, cancelled at once {t_cancelled:?}");
        assert!(t_cancelled * 20 < t_full, "{t_cancelled:?} vs {t_full:?}");

        let checks = AtomicUsize::new(0);
        assert!(build(&|| {
            checks.fetch_add(1, Ordering::SeqCst);
            false
        })
        .is_ok());
        let total = checks.load(Ordering::SeqCst);
        for stop_at in [2, 3, 4, 5, 6, 8, 100, total / 2, total - 1] {
            let seen = AtomicUsize::new(0);
            let result = build(&|| seen.fetch_add(1, Ordering::SeqCst) + 1 >= stop_at);
            assert!(result.is_err(), "cancelled at check {stop_at} of {total}");
        }
    }

    #[test]
    fn build_nested_is_the_stages_run_in_turn() {
        let (oa, ob, ia, ib) = sphere_pair(1.0);
        let params = NestedParams {
            glyph_spacing: 4.0,
            max_arc: 20.0,
            max_flow_cells: MAX_FLOW_CELLS,
        };
        let n = build_nested(&oa, &ob, &ia, &ib, params, &|| false).unwrap();
        let union = surface_nets(&oa.or(&ob));
        let mut union = label_union(&n.surfaces.intersection, union, &oa, &ob, &|| false).unwrap();
        let raw = union.owners().to_vec();
        union.clean_owner_islands(min_island_area(1.0));
        let cleaned = raw
            .iter()
            .zip(union.owners())
            .filter(|(a, b)| a != b)
            .count();
        println!("{cleaned} of {} union vertices cleaned", raw.len());
        assert!(cleaned > 0, "this pair has speckle to clean");
        assert_eq!(n.surfaces.union.mesh().positions, union.mesh().positions);
        assert_eq!(n.surfaces.union.normals(), union.normals());
        assert_eq!(
            n.surfaces.union.owners(),
            union.owners(),
            "the build uses the cleaned owners"
        );
        assert_eq!(n.surfaces.max_arc, 20.0, "the build keeps its trace length");
        let flow = solve_flow(&oa, &ob, &|| false).unwrap();
        let field: Option<&FlowField> = match &flow {
            FlowOutcome::Ready(f) => Some(f),
            FlowOutcome::Unavailable(_) => None,
        };
        let seeds = seed_glyphs(&n.surfaces.union, field, &ia, &ib, 4.0, 20.0);
        assert_eq!(seeds.len(), n.seeds.len());
        assert!(seeds
            .iter()
            .zip(&n.seeds)
            .all(|(a, b)| a.straight == b.straight
                && a.owner == b.owner
                && a.curve.as_ref().map(|c| c.points.len())
                    == b.curve.as_ref().map(|c| c.points.len())));
        assert!(seed_glyphs(&n.surfaces.union, field, &ia, &ib, 12.0, 20.0).len() < seeds.len());
    }

    fn merge(a: &Mesh, b: &Mesh) -> Mesh {
        let off = a.positions.len() as u32;
        Mesh {
            positions: a.positions.iter().chain(&b.positions).copied().collect(),
            triangles: a
                .triangles
                .iter()
                .copied()
                .chain(b.triangles.iter().map(|t| t.map(|v| v + off)))
                .collect(),
        }
    }

    fn surfaces_for(wt: &Mesh, ko: &Mesh, voxel: f32, spacing: f32, max_arc: f32) -> NestedBuild {
        let spec = GridSpec::covering(wt.bounds().unwrap(), ko.bounds().unwrap(), voxel).unwrap();
        let (oa, _) = voxelize(wt, &spec);
        let (ob, _) = voxelize(ko, &spec);
        let params = NestedParams {
            glyph_spacing: spacing,
            max_arc,
            max_flow_cells: MAX_FLOW_CELLS,
        };
        build_nested(
            &oa,
            &ob,
            &MeshIndex::new(wt).unwrap(),
            &MeshIndex::new(ko).unwrap(),
            params,
            &|| false,
        )
        .unwrap()
    }

    fn ends_of(strand: &Strand) -> (Vec3, Vec3) {
        (strand.points[0], *strand.points.last().unwrap())
    }

    #[test]
    fn nested_spheres_use_curves() {
        let outer = uv_sphere(Vec3::ZERO, 14.0, 64, 128);
        let inner = uv_sphere(Vec3::ZERO, 10.0, 64, 128);
        let n = surfaces_for(&outer, &inner, 0.5, 3.0, 40.0);
        assert!(matches!(*n.surfaces.flow, FlowOutcome::Ready(_)));
        assert!(n.seeds.len() > 50, "{} seeds", n.seeds.len());
        let strands = select_strands(&n.seeds, 10.0);
        assert_eq!(strands.len(), n.seeds.len());
        for s in &strands {
            assert!(s.curved && s.points.len() > 2 && s.colour == Animal::Wt);
            let (start, end) = ends_of(s);
            assert!(
                (start.length() - 14.0).abs() < 1.0,
                "start r {}",
                start.length()
            );
            assert!((end.length() - 10.0).abs() < 0.6, "end r {}", end.length());
        }
    }

    #[test]
    fn a_curve_longer_as_a_chord_than_the_gap_falls_back() {
        let outer = uv_sphere(Vec3::ZERO, 14.0, 64, 128);
        let inner = uv_sphere(Vec3::ZERO, 10.0, 64, 128);
        let n = surfaces_for(&outer, &inner, 0.5, 3.0, 40.0);
        assert!(n.seeds.len() > 50);
        for s in &n.seeds {
            let Curve {
                points,
                arc_len,
                chord,
            } = s.curve.as_ref().expect("a curve per seed");
            let end = *points.last().unwrap();
            assert!((chord - points[0].distance(end)).abs() < 1e-4, "{chord}");
            assert!(
                *chord > 3.0 && *arc_len >= *chord - 1e-4,
                "{chord} {arc_len}"
            );
        }
        let gap = 3.5;
        assert!(n
            .seeds
            .iter()
            .all(|s| s.curve.as_ref().unwrap().arc_len <= 2.0 * gap));
        assert!(n.seeds.iter().all(|s| s.straight.length > gap));
        assert!(select_strands(&n.seeds, gap).is_empty());
        let mut seeds = n.seeds.clone();
        for s in &mut seeds {
            s.straight.length = gap - 0.1;
        }
        let strands = select_strands(&seeds, gap);
        assert_eq!(strands.len(), seeds.len());
        assert!(strands.iter().all(|s| !s.curved && s.points.len() == 2));
        assert!(select_strands(&n.seeds, 5.0).iter().all(|s| s.curved));
    }

    fn slabs() -> (Mesh, Mesh) {
        (
            boxy(Vec3::ZERO, Vec3::new(40.0, 60.0, 60.0), 2.0),
            boxy(Vec3::new(70.0, 0.0, 0.0), Vec3::new(110.0, 60.0, 60.0), 2.0),
        )
    }

    #[test]
    fn side_by_side_sheets_fall_back_to_straight() {
        let (a, b) = slabs();
        let n = surfaces_for(&a, &b, 1.0, 6.0, 40.0);
        assert!(n.seeds.iter().all(|s| s.curve.is_none()));
        let strands = select_strands(&n.seeds, 35.0);
        assert!(!strands.is_empty());
        assert!(strands.len() < n.seeds.len(), "far sides are out of reach");
        for s in &strands {
            let (from, to) = ends_of(s);
            assert!(!s.curved && s.points.len() == 2);
            assert!(from.distance(to) <= 35.0 + 1e-3, "{}", from.distance(to));
        }
    }

    #[test]
    fn max_gap_filters_without_reseeding() {
        let (a, b) = slabs();
        let n = surfaces_for(&a, &b, 1.0, 6.0, 40.0);
        let before = n.seeds.clone();
        let small = select_strands(&n.seeds, 32.0);
        let big = select_strands(&n.seeds, 1000.0);
        assert!(!small.is_empty());
        assert!(small.len() < big.len(), "{} vs {}", small.len(), big.len());
        assert_eq!(big.len(), n.seeds.len());
        assert_eq!(before.len(), n.seeds.len());
        assert!(before
            .iter()
            .zip(&n.seeds)
            .all(|(x, y)| x.straight == y.straight));
        assert!(small
            .iter()
            .all(|s| big.iter().any(|t| t.points == s.points)));
    }

    #[test]
    fn too_long_curve_falls_back() {
        let at = |x: f32| Vec3::new(x, 0.0, 0.0);
        let seed = |curve_arc: f32, curve_chord: f32, straight_gap: f32| SeedGlyph {
            owner: Animal::Ko,
            curve: Some(Curve {
                points: vec![at(0.0), at(1.0), at(2.0)],
                arc_len: curve_arc,
                chord: curve_chord,
            }),
            straight: StraightLine {
                from: at(0.0),
                to: at(straight_gap),
                length: straight_gap,
            },
        };
        let gap = 10.0;
        let s = select_strands(&[seed(5.0 * gap, 0.0, 4.0)], gap);
        assert_eq!(s.len(), 1);
        assert!(!s[0].curved && s[0].points == vec![at(0.0), at(4.0)] && s[0].colour == Animal::Ko);
        let s = select_strands(&[seed(2.0 * gap, gap, 4.0)], gap);
        assert!(s[0].curved && s[0].points.len() == 3);
        let s = select_strands(&[seed(5.0, gap + 0.1, 4.0)], gap);
        assert!(!s[0].curved);
        assert!(select_strands(&[seed(5.0 * gap, 0.0, gap + 0.1)], gap).is_empty());
        assert!(select_strands(&[seed(5.0, gap + 1.0, gap + 0.1)], gap).is_empty());
        let mut none = seed(0.0, 0.0, 4.0);
        none.curve = None;
        assert!(!select_strands(&[none], gap)[0].curved);
        assert!(select_strands(&[], gap).is_empty());
    }

    #[test]
    fn unavailable_flow_still_gives_straight_lines() {
        let outer = uv_sphere(Vec3::ZERO, 14.0, 64, 128);
        let inner = uv_sphere(Vec3::ZERO, 10.0, 64, 128);
        let with_flow = surfaces_for(&outer, &inner, 0.5, 3.0, 40.0);
        let (wi, ki) = (
            MeshIndex::new(&outer).unwrap(),
            MeshIndex::new(&inner).unwrap(),
        );
        let seeds = seed_glyphs(&with_flow.surfaces.union, None, &wi, &ki, 3.0, 40.0);
        assert!(seeds.len() > 50);
        assert_eq!(seeds.len(), with_flow.seeds.len());
        assert!(seeds
            .iter()
            .zip(&with_flow.seeds)
            .all(|(a, b)| a.straight == b.straight));
        assert!(seeds.iter().all(|s| s.curve.is_none()));
        let strands = select_strands(&seeds, 10.0);
        assert_eq!(strands.len(), seeds.len());
        assert!(strands.iter().all(|s| !s.curved && s.points.len() == 2));
        assert!(strands.iter().all(|s| {
            let (a, b) = ends_of(s);
            (a.distance(b) - 4.0).abs() < 0.6
        }));
    }

    #[test]
    fn live_and_dead_components_mix() {
        let blob = cube(Vec3::new(40.0, -3.0, -3.0), 6.0);
        let wt = merge(&uv_sphere(Vec3::ZERO, 14.0, 64, 128), &blob);
        let ko = uv_sphere(Vec3::ZERO, 10.0, 64, 128);
        let n = surfaces_for(&wt, &ko, 0.5, 3.0, 60.0);
        assert!(matches!(*n.surfaces.flow, FlowOutcome::Ready(_)));
        let on_blob = |s: &SeedGlyph| s.straight.from.x > 30.0;
        let blob_seeds: Vec<_> = n.seeds.iter().filter(|s| on_blob(s)).collect();
        let sphere_seeds: Vec<_> = n.seeds.iter().filter(|s| !on_blob(s)).collect();
        assert!(blob_seeds.len() > 5 && sphere_seeds.len() > 50);
        assert!(blob_seeds.iter().all(|s| s.curve.is_none()));
        assert!(sphere_seeds.iter().all(|s| s.curve.is_some()));
        assert!(blob_seeds
            .iter()
            .all(|s| (s.straight.length - 33.0).abs() < 4.0));

        let strands = select_strands(&n.seeds, 40.0);
        assert_eq!(strands.len(), n.seeds.len());
        for (s, seed) in strands.iter().zip(&n.seeds) {
            assert_eq!(s.curved, !on_blob(seed));
            assert_eq!(s.points.len() == 2, on_blob(seed));
        }
        let strands = select_strands(&n.seeds, 20.0);
        assert_eq!(strands.len(), sphere_seeds.len());
        assert!(strands.iter().all(|s| s.curved));
    }

    fn nested_spheres(wt_r: f32, ko_r: f32) -> NestedSurfaces {
        let a = uv_sphere(Vec3::ZERO, wt_r, 48, 96);
        let b = uv_sphere(Vec3::ZERO, ko_r, 48, 96);
        let spec = GridSpec::covering(a.bounds().unwrap(), b.bounds().unwrap(), 1.0).unwrap();
        let (oa, _) = voxelize(&a, &spec);
        let (ob, _) = voxelize(&b, &spec);
        let NestedMeshes {
            intersection,
            union,
        } = nested_meshes(&oa, &ob, &|| false).unwrap();
        let union = label_union(&intersection, union, &oa, &ob, &|| false).unwrap();
        NestedSurfaces {
            intersection,
            union,
            flow: Arc::new(FlowOutcome::Unavailable("test".into())),
            max_arc: max_trace_arc(1.0),
        }
    }

    #[test]
    fn a_union_surface_needs_one_owner_and_one_normal_per_vertex() {
        let mesh = uv_sphere(Vec3::ZERO, 5.0, 8, 16);
        let n = mesh.positions.len();
        for owners in [0, 1, n - 1, n + 1] {
            assert!(
                UnionSurface::new(mesh.clone(), vec![Owner::Wt; owners]).is_none(),
                "{owners} owners for {n} vertices"
            );
        }
        for normals in [0, n - 1, n + 1] {
            let normals = vec![Vec3::Z; normals];
            assert!(UnionSurface::from_parts(mesh.clone(), normals, vec![Owner::Wt; n]).is_none());
        }
        let union = UnionSurface::new(mesh.clone(), vec![Owner::Wt; n]).unwrap();
        assert_eq!(union.normals(), mesh.vertex_normals());
        let smooth = union.smoothed();
        for shown in [union.shown(), smooth.shown()] {
            let lengths = (
                shown.positions.len(),
                shown.normals.len(),
                shown.owners.len(),
            );
            assert_eq!(lengths, (n, n, n));
        }
    }

    fn owned_lattice(owner: impl Fn(u32, u32) -> Owner) -> UnionSurface {
        let n = 20;
        let mesh = raster_lattice(n, 0.0);
        let owners = (0..n)
            .flat_map(|j| (0..n).map(move |i| (i, j)))
            .map(|(i, j)| owner(i, j))
            .collect();
        UnionSurface::new(mesh, owners).unwrap()
    }

    fn is_neighbour_of_centre(i: u32, j: u32) -> bool {
        matches!(
            (i, j),
            (9, 10) | (11, 10) | (10, 11) | (10, 9) | (11, 11) | (9, 9)
        )
    }

    #[test]
    fn a_one_vertex_shared_island_in_ko_becomes_ko() {
        let mut union = owned_lattice(|i, j| {
            if (i, j) == (10, 10) {
                Owner::Shared
            } else {
                Owner::Ko
            }
        });
        let passes = union.clean_owner_islands(min_island_area(1.0));
        let owners = union.owners();
        assert!(owners.iter().all(|&o| o == Owner::Ko), "{owners:?}");
        assert_eq!(passes, 1);
    }

    #[test]
    fn large_patches_are_untouched() {
        let half = |i: u32, _| if i < 10 { Owner::Wt } else { Owner::Ko };
        let mut union = owned_lattice(half);
        let before = union.owners().to_vec();
        assert_eq!(union.clean_owner_islands(min_island_area(1.0)), 0);
        assert_eq!(union.owners(), before);
        let thirds = |i: u32, _| match i {
            0..7 => Owner::Wt,
            7..14 => Owner::Shared,
            _ => Owner::Ko,
        };
        let mut union = owned_lattice(thirds);
        let before = union.owners().to_vec();
        assert_eq!(union.clean_owner_islands(min_island_area(1.0)), 0);
        assert_eq!(union.owners(), before);
    }

    #[test]
    fn ties_go_to_shared() {
        for (island, other) in [(Owner::Wt, Owner::Ko), (Owner::Ko, Owner::Wt)] {
            let mut union = owned_lattice(|i, j| match (i, j) {
                (10, 10) => island,
                (10, j) if j > 10 => other,
                (10, _) => Owner::Shared,
                (i, _) if i < 10 => other,
                _ => Owner::Shared,
            });
            let mut want = union.owners().to_vec();
            want[10 * 20 + 10] = Owner::Shared;
            assert_eq!(union.clean_owner_islands(min_island_area(1.0)), 1);
            assert_eq!(
                union.owners(),
                want,
                "a {island:?} island between {other:?} and Shared"
            );
        }
    }

    #[test]
    fn identical_inputs_stay_all_shared() {
        let mut n = nested_spheres(20.0, 20.0);
        assert!(n.union.owners().iter().all(|&o| o == Owner::Shared));
        let passes = n.union.clean_owner_islands(min_island_area(1.0));
        assert_eq!(passes, 0);
        assert!(n.union.owners().iter().all(|&o| o == Owner::Shared));
    }

    #[test]
    fn the_pass_limit_is_respected() {
        let union = owned_lattice(|i, j| {
            if (i, j) == (10, 10) {
                Owner::Shared
            } else if is_neighbour_of_centre(i, j) {
                Owner::Wt
            } else {
                Owner::Ko
            }
        });
        let area = min_island_area(1.0);
        let mut one = union.clone();
        assert_eq!(one.clean_owner_islands_with(area, 1), 1);
        let one = one.owners();
        let wt: Vec<usize> = (0..one.len()).filter(|&v| one[v] == Owner::Wt).collect();
        assert_eq!(wt.len(), 7, "after one pass the centre joined the ring");
        assert_eq!(one.iter().filter(|&&o| o == Owner::Shared).count(), 0);

        let mut two = union.clone();
        assert_eq!(two.clean_owner_islands_with(area, 2), 2);
        assert!(two.owners().iter().all(|&o| o == Owner::Ko));
        let mut all = union.clone();
        let passes = all.clean_owner_islands(area);
        assert!(passes <= MAX_ISLAND_PASSES);
        assert_eq!((passes, all.owners()), (2, two.owners()));
        assert_eq!(MAX_ISLAND_PASSES, 5);
    }

    #[test]
    fn concentric_spheres_keep_their_owners() {
        for (wt_r, ko_r, outside) in [(20.0, 24.0, Owner::Ko), (24.0, 20.0, Owner::Wt)] {
            let mut n = nested_spheres(wt_r, ko_r);
            let before = n.union.owners().to_vec();
            let specks = before.iter().filter(|&&o| o != outside).count();
            println!(
                "{wt_r} in {ko_r}: {specks} of {} vertices not {outside:?}",
                before.len()
            );
            assert!(specks * 20 < before.len(), "{outside:?} owns the union");
            n.union.clean_owner_islands(min_island_area(1.0));
            assert!(
                n.union.owners().iter().all(|&o| o == outside),
                "{wt_r} in {ko_r}"
            );
        }
    }

    #[test]
    fn crosses_sit_on_patches_in_the_other_colour() {
        let n = nested_spheres(20.0, 24.0);
        let normals = n.union.normals();
        let (size, lift) = (2.0, 0.25);
        let strands = cross_marks(n.union.shown(), 5.0, size, lift);
        assert!(strands.len() > 20, "{} strands", strands.len());
        assert_eq!(strands.len() % 2, 0);
        assert!(strands.iter().all(|s| s.colour == Animal::Wt && !s.curved));
        for pair in strands.chunks(2) {
            let centre = |s: &Strand| 0.5 * (s.points[0] + s.points[1]);
            assert_eq!(pair[0].points.len(), 2);
            assert!(centre(&pair[0]).distance(centre(&pair[1])) < 1e-4);
            let (i, d) = n
                .union
                .mesh()
                .positions
                .iter()
                .enumerate()
                .map(|(i, p)| (i, p.distance(centre(&pair[0]) - normals[i] * lift)))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap();
            assert!(d < 1e-3, "no union vertex under a cross ({d})");
            assert_ne!(n.union.owners()[i], Owner::Shared);
            let dirs: Vec<Vec3> = pair
                .iter()
                .map(|s| {
                    assert!((s.points[0].distance(s.points[1]) - size).abs() < 1e-4);
                    (s.points[1] - s.points[0]).normalize()
                })
                .collect();
            assert!(
                dirs[0].dot(dirs[1]).abs() < 0.05,
                "arms are not at 90 degrees"
            );
            assert!(dirs.iter().all(|d| d.dot(normals[i]).abs() < 0.05));
        }
    }

    #[test]
    fn crosses_take_the_other_colour_on_wt_patches() {
        let n = nested_spheres(24.0, 20.0);
        let strands = cross_marks(n.union.shown(), 5.0, 2.0, CROSS_LIFT_VOXELS);
        assert!(!strands.is_empty());
        assert!(strands.iter().all(|s| s.colour == Animal::Ko));
    }

    #[test]
    fn identical_inputs_have_no_crosses() {
        let n = nested_spheres(20.0, 20.0);
        assert!(n.union.owners().iter().all(|&o| o == Owner::Shared));
        let marks = cross_marks(n.union.shown(), 5.0, 2.0, CROSS_LIFT_VOXELS);
        assert!(marks.is_empty());
        let empty = UnionSurface::new(Mesh::default(), vec![]).unwrap();
        assert!(cross_marks(empty.shown(), 5.0, 2.0, 0.25).is_empty());
    }

    #[test]
    fn crosses_are_spaced() {
        let n = nested_spheres(20.0, 24.0);
        let spacing = 6.0;
        let strands = cross_marks(n.union.shown(), spacing, 2.0, 0.0);
        let centres: Vec<Vec3> = strands
            .chunks(2)
            .map(|p| 0.5 * (p[0].points[0] + p[0].points[1]))
            .collect();
        assert!(centres.len() > 10);
        for (i, a) in centres.iter().enumerate() {
            for b in &centres[i + 1..] {
                assert!(a.distance(*b) >= spacing - 1e-3);
            }
        }
        let wider = cross_marks(n.union.shown(), 2.0 * spacing, 2.0, 0.0);
        assert!(wider.len() < strands.len());
        assert_eq!(
            strands.len(),
            cross_marks(n.union.shown(), spacing, 2.0, 0.0).len()
        );
    }

    #[test]
    fn crosses_are_the_same_every_time() {
        let n = nested_spheres(20.0, 24.0);
        let marks = || {
            cross_marks(n.union.shown(), 6.0, 2.0, CROSS_LIFT_VOXELS)
                .into_iter()
                .map(|s| (s.points, s.colour, s.curved))
                .collect::<Vec<_>>()
        };
        let first = marks();
        assert!(!first.is_empty());
        assert_eq!(first, marks());
    }

    fn centres(strands: &[Strand]) -> Vec<Vec3> {
        strands
            .chunks(2)
            .map(|p| 0.5 * (p[0].points[0] + p[0].points[1]))
            .collect()
    }

    fn mixed_sphere() -> UnionSurface {
        let union = uv_sphere(Vec3::ZERO, 20.0, 48, 96);
        let owners = union
            .positions
            .iter()
            .map(|p| {
                if p.x < -6.0 {
                    Owner::Wt
                } else if p.x > 6.0 {
                    Owner::Ko
                } else {
                    Owner::Shared
                }
            })
            .collect();
        UnionSurface::new(union, owners).unwrap()
    }

    #[test]
    fn crosses_on_a_union_of_shared_wt_and_ko_patches() {
        let union = mixed_sphere();
        let strands = cross_marks(union.shown(), 4.0, 2.0, 0.0);
        let cs = centres(&strands);
        assert!(cs.len() > 20, "{} crosses", cs.len());
        let (mut on_wt, mut on_ko) = (0, 0);
        for (c, pair) in cs.iter().zip(strands.chunks(2)) {
            let i = union
                .mesh()
                .positions
                .iter()
                .position(|p| p.distance(*c) < 1e-3)
                .expect("a cross away from the vertices");
            match union.owners()[i] {
                Owner::Wt => {
                    on_wt += 1;
                    assert!(pair.iter().all(|s| s.colour == Animal::Ko));
                }
                Owner::Ko => {
                    on_ko += 1;
                    assert!(pair.iter().all(|s| s.colour == Animal::Wt));
                }
                Owner::Shared => panic!("a cross on a shared patch at {c}"),
            }
        }
        assert!(on_wt > 5 && on_ko > 5, "{on_wt} on WT, {on_ko} on KO");
        assert!(cs.iter().all(|c| c.x.abs() > 5.0), "a cross in the band");
    }

    #[test]
    fn crosses_are_lifted_a_quarter_voxel() {
        let n = nested_spheres(20.0, 24.0);
        let normals = n.union.normals();
        let voxel = 2.0;
        let strands = cross_marks(n.union.shown(), 5.0, 2.0, CROSS_LIFT_VOXELS * voxel);
        assert!(strands.len() > 20);
        for c in centres(&strands) {
            let (i, d) = n
                .union
                .mesh()
                .positions
                .iter()
                .zip(normals)
                .enumerate()
                .map(|(i, (p, nrm))| (i, (*p + *nrm * (0.25 * voxel)).distance(c)))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap();
            assert!(d < 1e-3, "vertex {i}: {d} from 0.25 voxel above it");
            assert!((c - n.union.mesh().positions[i]).length() > 0.45);
        }
    }

    #[test]
    fn crosses_follow_the_positions_and_normals_given() {
        let n = nested_spheres(20.0, 24.0);
        let smoothed_union = n.union.smoothed();
        let smooth = smoothed_union.mesh().positions.for_display();
        let smooth_normals = &smoothed_union.mesh().normals;
        assert_eq!(smooth, smoothed(n.union.mesh(), 10).for_display());
        assert_eq!(
            *smooth_normals,
            vertex_normals(smooth, &n.union.mesh().triangles)
        );
        assert!(
            smooth
                .iter()
                .zip(&n.union.mesh().positions)
                .any(|(a, b)| a.distance(*b) > 1e-3),
            "smoothing moved nothing"
        );
        let voxel = 2.0;
        let strands = cross_marks(smoothed_union.shown(), 5.0, 2.0, CROSS_LIFT_VOXELS * voxel);
        assert!(strands.len() > 20);
        for c in centres(&strands) {
            let d = smooth
                .iter()
                .zip(smooth_normals)
                .map(|(p, nrm)| (*p + *nrm * (0.25 * voxel)).distance(c))
                .fold(f32::MAX, f32::min);
            assert!(d < 1e-3, "no smoothed vertex under a cross ({d})");
        }
        let raw = cross_marks(n.union.shown(), 5.0, 2.0, CROSS_LIFT_VOXELS * voxel);
        let points = |v: &[Strand]| v.iter().map(|s| s.points.clone()).collect::<Vec<_>>();
        assert_ne!(
            points(&strands),
            points(&raw),
            "smoothing changes the crosses"
        );
    }
}
