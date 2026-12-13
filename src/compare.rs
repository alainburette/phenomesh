use crate::align::{principal_axes, AlignResult, FitKind, PerFit, Similarity};
use crate::distance::{distance_stats, signed_distances, Correspondence, DistanceStats};
use crate::flow::{Cancelled, FlowOutcome, MAX_FLOW_CELLS};
use crate::grid::{dice, jaccard, voxelize, GridError, GridSpec, Occupancy};
use crate::mesh::{bounds_of, Mesh};
use crate::metrics::{MetricRow, Unit};
use crate::nested::{
    build_nested, max_trace_arc, nested_meshes, seed_glyphs, NestedBuild, NestedMeshes,
    NestedParams, NestedSurfaces, SeedGlyph,
};
use crate::obj::{read_obj, ObjRegion};
use crate::repair::{repair, MeshReport};
use crate::scene::{find_scene, PleiadScene};
use crate::spatial::MeshIndex;
use crate::stl::read_stl;
use crate::thickness::{thickness, thickness_difference, thickness_stats, ThicknessStats};
use anyhow::Context;
use glam::{DVec3, Vec3};
use std::fmt;
use std::path::{Path, PathBuf};

pub struct Prepared {
    pub path: PathBuf,
    pub region: Option<String>,
    pub scene: Option<PleiadScene>,
    pub mesh: Mesh,
    pub report: MeshReport,
    pub normals: Vec<Vec3>,
    pub areas: Vec<f32>,
    pub index: MeshIndex,
    pub thickness: Vec<f32>,
    pub thickness_stats: ThicknessStats,
    pub bounds: (Vec3, Vec3),
    pub long_axis: Vec3,
    pub volume_centroid: DVec3,
    pub mean_wall_thickness: f64,
}

pub struct FitComparison {
    pub pose: Similarity,
    pub ko_aligned: Mesh,
    pub ko_aligned_index: MeshIndex,
    pub wt_to_ko: Correspondence,
    pub ko_to_wt: Correspondence,
    pub stats: DistanceStats,
    pub dice: f64,
    pub jaccard: f64,
    pub volume_ratio: f64,
    pub thickness_diff_unscaled: Vec<f32>,
    pub wt_occ: Occupancy,
    pub ko_occ: Occupancy,
}

pub enum LoadedFile {
    Stl(Mesh),
    Obj {
        regions: Vec<ObjRegion>,
        scene: Option<PleiadScene>,
    },
}

pub fn read_mesh_file(path: &Path) -> anyhow::Result<LoadedFile> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    match ext.as_deref() {
        Some("stl") => Ok(LoadedFile::Stl(read_stl(path)?)),
        Some("obj") => Ok(LoadedFile::Obj {
            regions: read_obj(path)?,
            scene: find_scene(path),
        }),
        _ => anyhow::bail!("unsupported file type (expected .stl or .obj)"),
    }
}

pub fn prepare(path: &Path) -> anyhow::Result<Prepared> {
    let mesh = read_stl(path)?;
    prepare_mesh(path.to_path_buf(), mesh)
}

pub fn prepare_mesh(path: PathBuf, mesh: Mesh) -> anyhow::Result<Prepared> {
    prepare_region(path, None, None, mesh)
}

pub fn prepare_region(
    path: PathBuf,
    region: Option<String>,
    scene: Option<PleiadScene>,
    mesh: Mesh,
) -> anyhow::Result<Prepared> {
    let (mesh, report) = repair(&mesh);
    let normals = mesh.vertex_normals();
    let areas = mesh.vertex_areas();
    let index = MeshIndex::new(&mesh).with_context(|| format!("preparing {}", path.display()))?;
    let thickness = thickness(&mesh, &normals, &index);
    let thickness_stats = thickness_stats(&thickness, &areas);
    let bounds = mesh.bounds().unwrap_or_default();
    let long_axis = principal_axes(&mesh).longest().as_vec3();
    let volume_centroid = mesh.volume_centroid();
    let mean_wall_thickness = mesh.mean_wall_thickness();
    Ok(Prepared {
        path,
        region,
        scene,
        mesh,
        report,
        normals,
        areas,
        index,
        thickness,
        thickness_stats,
        bounds,
        long_axis,
        volume_centroid,
        mean_wall_thickness,
    })
}

pub fn posed_bounds(ko: &Mesh, pose: &Similarity) -> (Vec3, Vec3) {
    bounds_of(ko.positions.iter().map(|&p| pose.apply(p)))
}

pub fn comparison_grid(
    wt: &Mesh,
    ko_posed: (Vec3, Vec3),
    voxel: f32,
) -> Result<GridSpec, GridError> {
    GridSpec::covering(wt.bounds().unwrap_or_default(), ko_posed, voxel)
}

#[derive(Debug)]
pub enum CompareError {
    Grid(GridError),
    Index(anyhow::Error),
}

impl fmt::Display for CompareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompareError::Grid(e) => write!(f, "{e}"),
            CompareError::Index(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for CompareError {}

pub fn compare_fit(
    wt: &Prepared,
    ko: &Prepared,
    pose: &Similarity,
    voxel: f32,
) -> Result<FitComparison, CompareError> {
    let ko_aligned = ko.mesh.map_positions(|p| pose.apply(p));
    let spec = comparison_grid(&wt.mesh, posed_bounds(&ko.mesh, pose), voxel)
        .map_err(CompareError::Grid)?;
    let ko_aligned_index = MeshIndex::new(&ko_aligned)
        .context("indexing the aligned second surface")
        .map_err(CompareError::Index)?;

    let wt_to_ko = signed_distances(&wt.mesh.positions, &ko_aligned_index);
    let ko_to_wt = signed_distances(&ko_aligned.positions, &wt.index);
    let ko_aligned_areas = ko_aligned.vertex_areas();
    let stats = distance_stats(
        &wt_to_ko.distance,
        &wt.areas,
        &ko_to_wt.distance,
        &ko_aligned_areas,
    );

    let (wt_occ, _) = voxelize(&wt.mesh, &spec);
    let (ko_occ, _) = voxelize(&ko_aligned, &spec);
    let thickness_diff_unscaled =
        thickness_difference(&wt.thickness, &ko.thickness, &ko_aligned, &wt_to_ko);
    let volume_ratio = pose.scale.powi(3) * ko.mesh.signed_volume() / wt.mesh.signed_volume();

    Ok(FitComparison {
        pose: *pose,
        dice: dice(&wt_occ, &ko_occ),
        jaccard: jaccard(&wt_occ, &ko_occ),
        ko_aligned,
        ko_aligned_index,
        wt_to_ko,
        ko_to_wt,
        stats,
        volume_ratio,
        thickness_diff_unscaled,
        wt_occ,
        ko_occ,
    })
}

pub fn nested_for(wt: &Prepared, fit: &FitComparison, glyph_spacing: f32) -> NestedBuild {
    nested_for_with_budget(wt, fit, glyph_spacing, MAX_FLOW_CELLS, &|| false)
        .expect("a build that is never cancelled always finishes")
}

pub fn nested_for_with_budget(
    wt: &Prepared,
    fit: &FitComparison,
    glyph_spacing: f32,
    max_flow_cells: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<NestedBuild, Cancelled> {
    build_nested(
        &fit.wt_occ,
        &fit.ko_occ,
        &wt.index,
        &fit.ko_aligned_index,
        NestedParams {
            glyph_spacing,
            max_arc: max_trace_arc(wt.mean_wall_thickness),
            max_flow_cells,
        },
        cancelled,
    )
}

pub fn nested_meshes_for(fit: &FitComparison) -> NestedMeshes {
    nested_meshes(&fit.wt_occ, &fit.ko_occ, &|| false)
        .expect("an extraction that is never cancelled always finishes")
}

pub fn seed_glyphs_for_fit(
    wt: &Prepared,
    fit: &FitComparison,
    surfaces: &NestedSurfaces,
    glyph_spacing: f32,
) -> Vec<SeedGlyph> {
    seed_glyphs(
        &surfaces.union,
        match &*surfaces.flow {
            FlowOutcome::Ready(f) => Some(f),
            FlowOutcome::Unavailable(_) => None,
        },
        &wt.index,
        &fit.ko_aligned_index,
        glyph_spacing,
        surfaces.max_arc,
    )
}

pub fn centroid_offset(wt: &Mesh, ko: &Mesh, pose: &Similarity) -> f64 {
    (pose.apply_f64(ko.volume_centroid()) - wt.volume_centroid()).length()
}

struct ObjectNames([&'static str; 12]);

impl ObjectNames {
    const S1: ObjectNames = ObjectNames([
        "s1_volume",
        "s1_area",
        "s1_centroid_x",
        "s1_centroid_y",
        "s1_centroid_z",
        "s1_pca_sd_1",
        "s1_pca_sd_2",
        "s1_pca_sd_3",
        "s1_thickness_mean",
        "s1_thickness_median",
        "s1_thickness_p95",
        "s1_closed",
    ]);
    const S2: ObjectNames = ObjectNames([
        "s2_volume",
        "s2_area",
        "s2_centroid_x",
        "s2_centroid_y",
        "s2_centroid_z",
        "s2_pca_sd_1",
        "s2_pca_sd_2",
        "s2_pca_sd_3",
        "s2_thickness_mean",
        "s2_thickness_median",
        "s2_thickness_p95",
        "s2_closed",
    ]);
}

fn object_rows(p: &Prepared, names: ObjectNames) -> Vec<MetricRow> {
    let c = p.mesh.volume_centroid();
    let sd = principal_axes(&p.mesh).std_dev;
    let t = &p.thickness_stats;
    let values = [
        (p.mesh.signed_volume(), Unit::Volume),
        (p.mesh.area(), Unit::Area),
        (c.x, Unit::Length),
        (c.y, Unit::Length),
        (c.z, Unit::Length),
        (sd.x, Unit::Length),
        (sd.y, Unit::Length),
        (sd.z, Unit::Length),
        (t.mean, Unit::Length),
        (t.median, Unit::Length),
        (t.p95, Unit::Length),
        (if p.report.closed() { 1.0 } else { 0.0 }, Unit::Bool),
    ];
    names
        .0
        .into_iter()
        .zip(values)
        .map(|(name, (v, unit))| MetricRow {
            name,
            values: PerFit::from_fn(|_| not_nan(v)),
            unit,
        })
        .collect()
}

fn not_nan(v: f64) -> Option<f64> {
    (!v.is_nan()).then_some(v)
}

pub fn metric_rows(
    wt: &Prepared,
    ko: &Prepared,
    fits: PerFit<Option<(&AlignResult, &FitComparison)>>,
) -> Vec<MetricRow> {
    let mut rows = Vec::with_capacity(37);
    let mut fit_row = |name: &'static str, unit: Unit, f: &dyn Fn(&FitComparison) -> f64| {
        rows.push(MetricRow {
            name,
            values: fits.map(|fit| fit.and_then(|(_, c)| not_nan(f(c)))),
            unit,
        });
    };
    fit_row("assd", Unit::Length, &|f| f.stats.assd);
    fit_row("rms_surface_distance", Unit::Length, &|f| f.stats.rms);
    fit_row("hausdorff", Unit::Length, &|f| f.stats.hausdorff);
    fit_row("hausdorff_95", Unit::Length, &|f| f.stats.hd95);
    fit_row("mean_signed_distance_s1_to_s2", Unit::Length, &|f| {
        f.stats.mean_signed_wt_to_ko
    });
    fit_row("volume_ratio_s2_s1", Unit::Ratio, &|f| f.volume_ratio);
    fit_row("dice", Unit::Ratio, &|f| f.dice);
    fit_row("jaccard", Unit::Ratio, &|f| f.jaccard);
    fit_row("fit_scale", Unit::Ratio, &|f| f.pose.scale);
    fit_row("fit_rotation_deg", Unit::Degrees, &|f| {
        f.pose.rotation_angle_deg()
    });
    fit_row("fit_translation", Unit::Length, &|f| {
        f.pose.translation.length()
    });
    fit_row("fit_centroid_offset", Unit::Length, &|f| {
        centroid_offset(&wt.mesh, &ko.mesh, &f.pose)
    });
    rows.push(MetricRow {
        name: "icp_rms",
        values: fits.map(|fit| fit.and_then(|(a, _)| a.icp_rms)),
        unit: Unit::Length,
    });

    rows.extend(object_rows(wt, ObjectNames::S1));
    rows.extend(object_rows(ko, ObjectNames::S2));
    for kind in FitKind::ALL {
        if fits[kind].is_none() {
            for r in &mut rows {
                r.values[kind] = None;
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_load_error_names_the_file_once() {
        let dir = crate::test_support::TempDir::new("load-error");
        let bad_obj = dir.join("bad.obj");
        std::fs::write(&bad_obj, "f 1 2 3\n").unwrap();
        let bad_stl = dir.join("bad.stl");
        std::fs::write(&bad_stl, "solid x\nnonsense\n").unwrap();
        for path in [
            bad_obj,
            bad_stl,
            dir.join("missing.obj"),
            dir.join("missing.stl"),
        ] {
            let message = format!("{:#}", read_mesh_file(&path).err().expect("fails"));
            let name = path.file_name().unwrap().to_str().unwrap();
            assert_eq!(message.matches(name).count(), 1, "{message}");
        }
    }

    use super::*;
    use crate::align::StartCandidate;
    use crate::grid::default_voxel;
    use crate::nested::{default_max_gap, select_strands, Animal, Owner};
    use crate::test_support::{example_stl, uv_sphere};

    #[test]
    fn read_mesh_file_dispatches_on_extension() {
        let d = std::env::temp_dir().join(format!("phenomesh-readmesh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let obj = d.join("a.OBJ");
        std::fs::write(&obj, "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        match read_mesh_file(&obj).unwrap() {
            LoadedFile::Obj { regions, scene } => {
                assert_eq!(regions.len(), 1);
                assert!(scene.is_none());
            }
            LoadedFile::Stl(_) => panic!("expected an OBJ"),
        }
        let txt = d.join("a.txt");
        std::fs::write(&txt, "x").unwrap();
        let err = read_mesh_file(&txt).err().unwrap();
        assert!(err.to_string().contains("unsupported file type"), "{err}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn prepare_region_records_region_and_scene() {
        let p = prepare_region(
            PathBuf::from("x.obj"),
            Some("root".into()),
            None,
            uv_sphere(Vec3::ZERO, 1.0, 16, 32),
        )
        .unwrap();
        assert_eq!(p.region.as_deref(), Some("root"));
        assert!(p.scene.is_none());
        let q = prepare_mesh(PathBuf::from("y.stl"), uv_sphere(Vec3::ZERO, 1.0, 16, 32)).unwrap();
        assert!(q.region.is_none());
    }

    fn sphere_prepared(center: Vec3, r: f32) -> Prepared {
        prepare_mesh(PathBuf::from("sphere"), uv_sphere(center, r, 64, 128)).unwrap()
    }

    #[test]
    fn identical_inputs_compare_as_identical() {
        let s = sphere_prepared(Vec3::ZERO, 20.0);
        let f = compare_fit(&s, &s, &Similarity::IDENTITY, 1.0).unwrap();
        assert!((f.dice - 1.0).abs() < 1e-12);
        assert!(f.stats.hausdorff < 1e-4);
        assert!((f.volume_ratio - 1.0).abs() < 1e-9);
        assert!(nested_for(&s, &f, 4.0).seeds.is_empty());
    }

    #[test]
    fn disjoint_objects_have_zero_overlap_but_glyphs() {
        let (a, b) = (
            sphere_prepared(Vec3::ZERO, 10.0),
            sphere_prepared(Vec3::new(100.0, 0.0, 0.0), 10.0),
        );
        let f = compare_fit(&a, &b, &Similarity::IDENTITY, 1.0).unwrap();
        assert_eq!((f.dice, f.jaccard), (0.0, 0.0));
        let n = nested_for(&a, &f, 4.0);
        assert!(n.surfaces.intersection.is_empty());
        assert!(!n.seeds.is_empty());
        assert!(n
            .seeds
            .iter()
            .all(|g| g.straight.length > 70.0 && g.curve.is_none()));
        assert!(select_strands(&n.seeds, default_max_gap(a.mesh.mean_wall_thickness())).is_empty());
        assert!(!select_strands(&n.seeds, 200.0).is_empty());
    }

    #[test]
    fn bigger_ko_owns_the_outer_union() {
        let wt = sphere_prepared(Vec3::ZERO, 20.0);
        let ko = sphere_prepared(Vec3::ZERO, 24.0);
        let f = compare_fit(&wt, &ko, &Similarity::IDENTITY, 1.0).unwrap();
        let n = nested_for(&wt, &f, 4.0);
        let owners = n.surfaces.union.owners();
        let ko_frac =
            owners.iter().filter(|&&o| o == Owner::Ko).count() as f64 / owners.len() as f64;
        let lens: Vec<f32> = n.seeds.iter().map(|g| g.straight.length).collect();
        let mean = lens.iter().sum::<f32>() / lens.len() as f32;
        println!(
            "bigger KO: Ko owner fraction {ko_frac:.4}, {} seeds, length mean {mean:.3} min {:.3} max {:.3}",
            lens.len(),
            lens.iter().copied().fold(f32::MAX, f32::min),
            lens.iter().copied().fold(0.0, f32::max)
        );
        assert!(ko_frac > 0.9, "{ko_frac}");
        assert!(!n.seeds.is_empty());
        assert!(n.seeds.iter().all(|g| g.owner == Animal::Ko));
        assert!(matches!(*n.surfaces.flow, FlowOutcome::Ready(_)));
        assert!(n.seeds.iter().all(|g| g.curve.is_some()));
        assert!(lens.iter().all(|l| (l - 4.0).abs() < 1.0), "{lens:?}");
        assert!((f.volume_ratio - (24.0f64 / 20.0).powi(3)).abs() < 0.02);
    }

    #[test]
    fn the_comparison_grid_is_the_one_compare_fit_uses() {
        let wt = sphere_prepared(Vec3::ZERO, 20.0);
        let ko = sphere_prepared(Vec3::new(1.0, -2.0, 0.5), 9.3);
        let pose = Similarity {
            rotation: glam::DMat3::from_euler(glam::EulerRot::XYZ, 0.31, -1.2, 2.7),
            translation: DVec3::new(0.123_456_7, -3.3, 7.77),
            scale: 1.913,
        };
        let f = compare_fit(&wt, &ko, &pose, 0.9).unwrap();
        assert_eq!(
            posed_bounds(&ko.mesh, &pose),
            f.ko_aligned.bounds().unwrap()
        );
        assert_eq!(
            comparison_grid(&wt.mesh, posed_bounds(&ko.mesh, &pose), 0.9),
            GridSpec::covering(
                wt.mesh.bounds().unwrap(),
                f.ko_aligned.bounds().unwrap(),
                0.9
            )
        );
        assert_eq!(
            posed_bounds(&Mesh::default(), &pose),
            (Vec3::ZERO, Vec3::ZERO)
        );
    }

    #[test]
    fn scaled_pose_scales_volume_ratio_and_vertex_order_is_kept() {
        let wt = sphere_prepared(Vec3::ZERO, 20.0);
        let ko = sphere_prepared(Vec3::ZERO, 10.0);
        let pose = Similarity {
            scale: 2.0,
            ..Similarity::IDENTITY
        };
        let f = compare_fit(&wt, &ko, &pose, 1.0).unwrap();
        assert!((f.volume_ratio - 1.0).abs() < 1e-9);
        assert!(f.dice > 0.97, "{}", f.dice);
        assert_eq!(f.ko_aligned.positions.len(), ko.mesh.positions.len());
        assert!((f.ko_aligned.positions[5] - ko.mesh.positions[5] * 2.0).length() < 1e-4);
        assert!(f.stats.hausdorff < 0.5, "{}", f.stats.hausdorff);
        let mean = |v: &[f32]| {
            let v: Vec<_> = v.iter().copied().filter(|t| t.is_finite()).collect();
            v.iter().sum::<f32>() / v.len() as f32
        };
        let own_units = mean(&wt.thickness) - mean(&ko.thickness);
        assert!(own_units > 5.0, "{own_units}");
        let diff = mean(&f.thickness_diff_unscaled);
        assert!(
            (diff - own_units).abs() < 0.1 * own_units,
            "{diff} vs {own_units}"
        );
    }

    #[test]
    fn a_first_surface_with_no_points_spans_the_grid_from_the_origin() {
        let ko = (Vec3::splat(1.0), Vec3::splat(3.0));
        assert_eq!(
            comparison_grid(&Mesh::default(), ko, 0.5),
            GridSpec::covering((Vec3::ZERO, Vec3::ZERO), ko, 0.5)
        );
    }

    #[test]
    fn oversized_grid_surfaces_a_grid_error() {
        let s = sphere_prepared(Vec3::ZERO, 20.0);
        let err = compare_fit(&s, &s, &Similarity::IDENTITY, 1e-4)
            .err()
            .unwrap();
        assert!(matches!(
            err,
            CompareError::Grid(GridError::TooLarge { .. })
        ));
    }

    #[test]
    fn prepare_uses_the_repaired_mesh() {
        let mut open = uv_sphere(Vec3::ZERO, 10.0, 16, 32);
        open.triangles.truncate(open.triangles.len() - 2);
        let p = prepare_mesh(PathBuf::from("open"), open.clone()).unwrap();
        assert!(p.report.closed());
        assert!(p.report.holes_filled > 0);
        assert!(p.mesh.triangles.len() > open.triangles.len());
        assert_eq!(p.normals.len(), p.mesh.positions.len());
        assert_eq!(p.areas.len(), p.mesh.positions.len());
        assert_eq!(p.thickness.len(), p.mesh.positions.len());
    }

    #[test]
    fn centroid_offset_follows_the_pose() {
        let wt = uv_sphere(Vec3::ZERO, 10.0, 16, 32);
        let ko = uv_sphere(Vec3::new(5.0, 0.0, 0.0), 5.0, 16, 32);
        assert!((centroid_offset(&wt, &ko, &Similarity::IDENTITY) - 5.0).abs() < 1e-3);
        let pose = Similarity {
            scale: 2.0,
            translation: glam::DVec3::new(-10.0, 0.0, 0.0),
            ..Similarity::IDENTITY
        };
        assert!(centroid_offset(&wt, &ko, &pose) < 1e-3);
    }

    #[test]
    fn a_spacing_change_regenerates_only_the_glyphs() {
        let a = sphere_prepared(Vec3::ZERO, 20.0);
        let b = sphere_prepared(Vec3::new(5.0, 0.0, 0.0), 20.0);
        let f = compare_fit(&a, &b, &Similarity::IDENTITY, 1.0).unwrap();
        let n = nested_for(&a, &f, 4.0);
        let wider = seed_glyphs_for_fit(&a, &f, &n.surfaces, 12.0);
        assert!(!wider.is_empty() && wider.len() < n.seeds.len());
        assert_eq!(wider.len(), nested_for(&a, &f, 12.0).seeds.len());
        assert!(nested_for_with_budget(&a, &f, 4.0, MAX_FLOW_CELLS, &|| true).is_err());
    }

    #[test]
    fn prepare_rejects_an_empty_mesh() {
        assert!(prepare_mesh(PathBuf::from("empty"), Mesh::default()).is_err());
    }

    #[test]
    fn metric_rows_have_the_documented_order_and_values() {
        let wt = sphere_prepared(Vec3::ZERO, 20.0);
        let ko = sphere_prepared(Vec3::ZERO, 24.0);
        let rigid_pose = Similarity {
            translation: glam::DVec3::new(3.0, 4.0, 0.0),
            ..Similarity::IDENTITY
        };
        let fr = compare_fit(&wt, &ko, &rigid_pose, 1.0).unwrap();
        let fs = compare_fit(&wt, &ko, &Similarity::IDENTITY, 1.0).unwrap();
        let ar = AlignResult {
            kind: FitKind::Rigid,
            pose: rigid_pose,
            icp_rms: Some(1.25),
            candidate: StartCandidate::AsImaged,
            refine_iterations: 3,
        };
        let a_s = AlignResult {
            kind: FitKind::Scaled,
            pose: Similarity::IDENTITY,
            icp_rms: Some(0.5),
            candidate: StartCandidate::AsImaged,
            refine_iterations: 3,
        };
        let a_x = AlignResult {
            kind: FitKind::AsExported,
            pose: Similarity::IDENTITY,
            icp_rms: None,
            candidate: StartCandidate::AsExported,
            refine_iterations: 0,
        };
        let rows = metric_rows(
            &wt,
            &ko,
            PerFit::from([Some((&ar, &fr)), Some((&a_s, &fs)), Some((&a_x, &fs))]),
        );
        let names: Vec<&str> = rows.iter().map(|r| r.name).collect();
        let obj = |p: &str| {
            [
                "volume",
                "area",
                "centroid_x",
                "centroid_y",
                "centroid_z",
                "pca_sd_1",
                "pca_sd_2",
                "pca_sd_3",
                "thickness_mean",
                "thickness_median",
                "thickness_p95",
                "closed",
            ]
            .map(|n| format!("{p}_{n}"))
        };
        let mut want: Vec<String> = [
            "assd",
            "rms_surface_distance",
            "hausdorff",
            "hausdorff_95",
            "mean_signed_distance_s1_to_s2",
            "volume_ratio_s2_s1",
            "dice",
            "jaccard",
            "fit_scale",
            "fit_rotation_deg",
            "fit_translation",
            "fit_centroid_offset",
            "icp_rms",
        ]
        .map(String::from)
        .to_vec();
        want.extend(obj("s1"));
        want.extend(obj("s2"));
        assert_eq!(names, want);

        let row = |n: &str| rows.iter().find(|r| r.name == n).unwrap();
        let rigid = |n: &str| row(n).values[FitKind::Rigid].unwrap();
        assert!((rigid("fit_translation") - 5.0).abs() < 1e-12);
        assert_eq!(row("fit_translation").values[FitKind::Scaled], Some(0.0));
        let offset = row("fit_centroid_offset");
        assert_eq!(offset.unit, Unit::Length);
        assert!(
            (rigid("fit_centroid_offset") - 5.0).abs() < 1e-3,
            "{:?}",
            offset.values
        );
        assert!(
            offset.values[FitKind::Scaled].unwrap() < 1e-3,
            "{:?}",
            offset.values
        );
        assert_eq!(row("icp_rms").values[FitKind::Rigid], Some(1.25));
        assert_eq!(row("icp_rms").values[FitKind::Scaled], Some(0.5));
        assert_eq!(row("fit_scale").values[FitKind::Rigid], Some(1.0));
        assert_eq!(row("dice").values[FitKind::Rigid], Some(fr.dice));
        assert_eq!(row("dice").values[FitKind::Scaled], Some(fs.dice));
        assert_eq!(row("dice").unit, Unit::Ratio);
        assert_eq!(row("assd").unit, Unit::Length);
        assert_eq!(row("fit_rotation_deg").unit, Unit::Degrees);
        let wt_vol = row("s1_volume");
        assert_eq!(
            wt_vol.values[FitKind::Rigid],
            wt_vol.values[FitKind::Scaled]
        );
        assert_eq!(wt_vol.unit, Unit::Volume);
        assert!((rigid("s1_volume") - wt.mesh.signed_volume()).abs() < 1e-6);
        assert_eq!(row("s1_area").unit, Unit::Area);
        assert_eq!(row("s1_closed").values[FitKind::Rigid], Some(1.0));
        assert_eq!(row("s2_closed").unit, Unit::Bool);
        assert!(rigid("s1_centroid_x").abs() < 1e-3);
        assert!(
            (rigid("s1_thickness_median") - 35.3).abs() < 2.0,
            "{}",
            rigid("s1_thickness_median")
        );
        assert!(rigid("s1_pca_sd_1") > 0.0);
        assert_eq!(
            wt_vol.values[FitKind::Scaled],
            wt_vol.values[FitKind::AsExported]
        );
        assert!(row("s2_closed").values.into_iter().all(|v| v == Some(1.0)));
        assert_eq!(row("dice").values[FitKind::AsExported], Some(fs.dice));
        assert_eq!(row("icp_rms").values[FitKind::AsExported], None);
    }

    #[test]
    fn metric_rows_leave_missing_fits_empty() {
        let wt = sphere_prepared(Vec3::ZERO, 20.0);
        let ko = sphere_prepared(Vec3::ZERO, 24.0);
        let f = compare_fit(&wt, &ko, &Similarity::IDENTITY, 1.0).unwrap();
        let a = AlignResult {
            kind: FitKind::Rigid,
            pose: Similarity::IDENTITY,
            icp_rms: Some(1.0),
            candidate: StartCandidate::AsImaged,
            refine_iterations: 1,
        };
        let rows = metric_rows(
            &wt,
            &ko,
            PerFit::from([Some((&a, &f)), Some((&a, &f)), None]),
        );
        assert_eq!(rows.len(), 37);
        assert!(rows.iter().all(|r| r.values[FitKind::AsExported].is_none()));
        let dice = rows.iter().find(|r| r.name == "dice").unwrap();
        assert!(dice.values[FitKind::Rigid].is_some_and(f64::is_finite));
        assert!(dice.values[FitKind::Scaled].is_some_and(f64::is_finite));
        let vol = rows.iter().find(|r| r.name == "s1_volume").unwrap();
        assert_eq!(vol.values[FitKind::Rigid], vol.values[FitKind::Scaled]);
    }

    #[test]
    #[ignore = "needs the example STL; run scripts/run-example-tests.sh"]
    fn example_compare_is_fast_enough() {
        let path = example_stl().expect("example STL not found");
        let wt = prepare(&path).unwrap();
        let voxel = default_voxel(wt.mean_wall_thickness);
        let start = std::time::Instant::now();
        let f = compare_fit(&wt, &wt, &Similarity::IDENTITY, voxel).unwrap();
        let t_compare = start.elapsed();
        let n = nested_for(&wt, &f, 6.0 * voxel);
        let total = start.elapsed();
        println!(
            "example: voxel {voxel:.3}, compare_fit {t_compare:?}, nested_for {:?}, total {total:?}, dice {:.6}, seeds {}, union verts {}",
            total - t_compare,
            f.dice,
            n.seeds.len(),
            n.surfaces.union.mesh().positions.len()
        );
        assert!(f.dice > 0.999, "{}", f.dice);
        assert!(total.as_secs_f64() < 4.0, "{total:?}");
    }
}
