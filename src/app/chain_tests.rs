use super::chain::runner::JobKind;
use super::chain::{Chain, Demand, Glyphs, NestedState, Pair, Stale};
use super::render::LayerKey;
use super::{describe_error, describe_inactive_fit_error, refine_available, total_pose, Role};
use crate::align::{FitKind, Nudge, PerFit, Similarity, StartCandidate};
use crate::compare::{compare_fit, prepare_mesh, Prepared};
use crate::grid::GridError;
use crate::mesh::Mesh;
use crate::stl::write_stl_binary;
use crate::test_support::{
    cube, example_obj, example_stl, tetra, uv_sphere, write_pleiad_obj, write_scene, write_sphere,
    TempDir,
};
use glam::{DMat3, DVec3, Mat4, Vec3};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SETTLED: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
struct View {
    nested: bool,
    crosses: bool,
    smoothing: bool,
    glyph_spacing_voxels: f32,
    max_gap_walls: f32,
    cross_spacing_voxels: f32,
    cross_size_voxels: f32,
}

impl View {
    const OVERLAY: View = View {
        nested: false,
        crosses: false,
        smoothing: false,
        glyph_spacing_voxels: 6.0,
        max_gap_walls: 3.0,
        cross_spacing_voxels: 6.0,
        cross_size_voxels: 2.4,
    };

    const NESTED: View = View {
        nested: true,
        crosses: true,
        ..View::OVERLAY
    };

    fn demand(&self, chain: &Chain) -> Demand {
        let voxel = chain.comparison_voxel();
        let wall = chain.wt_wall();
        Demand {
            nested: self.nested,
            crosses: self.nested && self.crosses,
            smoothing: self.smoothing,
            glyph_spacing: voxel.map(|v| self.glyph_spacing_voxels * v),
            max_gap: wall.map(|w| self.max_gap_walls * w as f32),
            cross_spacing: voxel.map(|v| self.cross_spacing_voxels * v),
            cross_size: voxel.map(|v| self.cross_size_voxels * v),
        }
    }
}

fn pump(chain: &mut Chain, view: &View, now: Instant) {
    chain.run_started();
    chain.pump(now, |chain, _| view.demand(chain));
}

fn settle(chain: &mut Chain, view: &View, now: Instant) {
    for _ in 0..100 {
        pump(chain, view, now);
        if chain.busy().is_empty() {
            return;
        }
    }
    panic!("still busy after 100 pumps: {:?}", chain.busy());
}

fn compared(wt: PathBuf, ko: PathBuf, now: Instant) -> Chain {
    let mut chain = Chain::stepped();
    chain.open(Role::Wt, wt);
    chain.open(Role::Ko, ko);
    settle(&mut chain, &View::OVERLAY, now);
    let results = chain.results();
    assert!(results.comparisons.is_some(), "{:?}", results.compare_error);
    chain
}

fn row(chain: &Chain, name: &str) -> PerFit<Option<f64>> {
    let comparisons = chain.results().comparisons.expect("compared");
    let row = comparisons.rows.iter().find(|r| r.name == name);
    row.expect(name).values
}

fn file_name(chain: &Chain, role: Role) -> Option<String> {
    let object = chain.object(role)?;
    Some(object.path.file_name()?.to_string_lossy().into_owned())
}

#[test]
fn a_file_that_fails_to_load_keeps_the_previous_object_and_its_numbers() {
    let dir = TempDir::new("chain-bad-file");
    let s = write_sphere(&dir, "s.stl", Vec3::ZERO, 20.0);
    let now = Instant::now();
    let mut chain = compared(s.clone(), s, now);
    assert!((row(&chain, "dice")[FitKind::Rigid].unwrap() - 1.0).abs() < 1e-9);
    let numbers = Arc::clone(chain.results().comparisons.unwrap());

    let junk = dir.join("junk.stl");
    std::fs::write(&junk, "this is not an stl").unwrap();
    chain.open(Role::Ko, junk);
    settle(&mut chain, &View::OVERLAY, now);
    let results = chain.results();
    assert!(results.file_errors[Role::Ko].is_some());
    assert!(results.file_errors[Role::Wt].is_none());
    assert_eq!(file_name(&chain, Role::Ko).as_deref(), Some("s.stl"));
    assert!(Arc::ptr_eq(results.comparisons.unwrap(), &numbers));

    let bad = dir.join("bad.obj");
    std::fs::write(&bad, "o x\nv 0 0 0\nv 1 0 0\nv 0 one 0\nf 1 2 3\n").unwrap();
    chain.open(Role::Wt, bad);
    settle(&mut chain, &View::OVERLAY, now);
    let error = chain.results().file_errors[Role::Wt].clone().unwrap();
    assert!(error.contains("bad.obj"), "{error}");
    assert_eq!(file_name(&chain, Role::Wt).as_deref(), Some("s.stl"));
    assert!(chain.opening_file(Role::Wt).is_none(), "no picker");
    assert!(Arc::ptr_eq(chain.results().comparisons.unwrap(), &numbers));
}

#[test]
fn a_new_object_hides_the_old_results_at_once_and_brings_its_own() {
    let dir = TempDir::new("chain-new-object");
    let a = write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0);
    let now = Instant::now();
    let mut chain = compared(a.clone(), a, now);
    settle(&mut chain, &View::NESTED, now);
    assert!(chain.results().nested.is_some());
    let first_ko_volume = row(&chain, "s2_volume")[FitKind::Rigid].unwrap();

    chain.open(Role::Ko, write_sphere(&dir, "b.stl", Vec3::X, 22.0));
    let results = chain.results();
    assert!(
        results.comparisons.is_some() && results.nested.is_some(),
        "the pair stays while the new file loads"
    );
    pump(&mut chain, &View::NESTED, now);
    assert_eq!(file_name(&chain, Role::Ko).as_deref(), Some("b.stl"));
    let results = chain.results();
    assert!(results.fits.is_none() && results.active_fit.is_none());
    assert!(results.comparisons.is_none() && results.nested.is_none());
    assert!(chain.shown()[Role::Ko].is_none(), "KO not at the old pose");
    assert!(chain.ko_model().is_none());

    settle(&mut chain, &View::NESTED, now);
    let results = chain.results();
    assert!(results.nested.is_some());
    let wt = chain.object(Role::Wt).unwrap();
    let ko = chain.object(Role::Ko).unwrap();
    assert!(results.comparisons.unwrap().key.pair == Pair::of(wt, ko));
    assert!(row(&chain, "s2_volume")[FitKind::Rigid].unwrap() > first_ko_volume);
}

#[test]
fn a_fit_of_the_previous_pair_is_never_applied_after_a_new_object_lands_in_the_same_pump() {
    let dir = TempDir::new("chain-same-batch");
    let a = write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0);
    let now = Instant::now();
    let mut chain = compared(a.clone(), a, now);

    chain.open(Role::Wt, write_sphere(&dir, "a2.stl", Vec3::ZERO, 21.0));
    chain.run_started();
    chain.open(Role::Ko, write_sphere(&dir, "c.stl", Vec3::X, 22.0));
    chain.pump(now, |chain, _| View::OVERLAY.demand(chain));
    assert_eq!(chain.busy(), [JobKind::LoadKo, JobKind::Align]);
    chain.run_started();
    chain.pump(now, |chain, _| View::OVERLAY.demand(chain));
    assert!(
        chain.results().fits.is_none(),
        "the fits of WT's new file with KO's old one"
    );

    settle(&mut chain, &View::OVERLAY, now);
    let wt = chain.object(Role::Wt).unwrap();
    let ko = chain.object(Role::Ko).unwrap();
    assert_eq!(file_name(&chain, Role::Ko).as_deref(), Some("c.stl"));
    assert!(chain.results().comparisons.unwrap().key.pair == Pair::of(wt, ko));
}

#[test]
fn a_failed_comparison_keeps_the_previous_numbers_and_waits_for_its_inputs_to_change() {
    let dir = TempDir::new("chain-compare-failed");
    let s = write_sphere(&dir, "s.stl", Vec3::ZERO, 20.0);
    let mut now = Instant::now();
    let mut chain = compared(s.clone(), s, now);
    let numbers = Arc::clone(chain.results().comparisons.unwrap());

    let far = Nudge {
        shift: [1e7, 0.0, 0.0],
        ..Nudge::default()
    };
    for kind in FitKind::ALL {
        chain.set_nudge(kind, far, now);
    }
    now += SETTLED;
    settle(&mut chain, &View::OVERLAY, now);
    let error = chain.results().compare_error.unwrap().to_string();
    assert!(error.contains("use a voxel size of at least"), "{error}");
    assert!(Arc::ptr_eq(chain.results().comparisons.unwrap(), &numbers));
    for _ in 0..3 {
        pump(&mut chain, &View::OVERLAY, now);
        assert!(chain.busy().is_empty(), "not tried again");
    }

    for kind in FitKind::ALL {
        chain.set_nudge(kind, Nudge::default(), now);
    }
    now += SETTLED;
    pump(&mut chain, &View::OVERLAY, now);
    assert!(
        chain.busy().is_empty(),
        "the numbers on screen are for these inputs"
    );
    assert_eq!(chain.results().compare_error, None);
    assert!(Arc::ptr_eq(chain.results().comparisons.unwrap(), &numbers));

    chain.set_nudge(FitKind::Rigid, far, now);
    now += SETTLED;
    settle(&mut chain, &View::OVERLAY, now);
    assert!(chain.results().compare_error.is_none());
    let nudged = chain.results().comparisons.unwrap();
    assert!(nudged.fit(FitKind::Rigid).is_none() && nudged.fit(FitKind::Scaled).is_some());
}

#[test]
fn the_comparison_on_screen_carries_the_voxel_it_was_computed_at() {
    let dir = TempDir::new("chain-voxel-currency");
    let s = write_sphere(&dir, "s.stl", Vec3::ZERO, 20.0);
    let mut now = Instant::now();
    let mut chain = compared(s.clone(), s, now);
    let default = chain.current_voxel().unwrap();
    let (coarser, finer) = (1.2 * default, 0.8 * default);

    chain.set_voxel(coarser, now);
    now += SETTLED;
    pump(&mut chain, &View::OVERLAY, now);
    assert_eq!(chain.busy(), [JobKind::Compare]);
    chain.set_voxel(finer, now);
    pump(&mut chain, &View::OVERLAY, now);
    assert!(chain.busy().is_empty() && chain.recompare_pending());
    assert_eq!(chain.results().comparisons.unwrap().key.voxel, coarser);
    assert_eq!(chain.current_voxel(), Some(finer), "the slider moved on");

    now += SETTLED;
    settle(&mut chain, &View::OVERLAY, now);
    assert_eq!(chain.results().comparisons.unwrap().key.voxel, finer);
}

#[test]
fn the_voxel_starts_at_wt_s_default_and_follows_a_new_wt() {
    let dir = TempDir::new("chain-wall");
    let small = write_sphere(&dir, "small.stl", Vec3::ZERO, 10.0);
    let big = write_sphere(&dir, "big.stl", Vec3::ZERO, 30.0);
    let now = Instant::now();
    let mut chain = compared(small.clone(), small, now);
    let check = |chain: &Chain| {
        let mesh = &chain.object(Role::Wt).unwrap().mesh;
        let default = crate::grid::default_voxel(mesh.mean_wall_thickness());
        assert_eq!(chain.wt_default_voxel(), Some(default));
        assert_eq!(chain.current_voxel(), Some(default));
        default
    };
    let first = check(&chain);

    chain.set_voxel(1.5 * first, now);
    chain.open(Role::Wt, big);
    settle(&mut chain, &View::OVERLAY, now + SETTLED);
    let second = check(&chain);
    assert!(second > 2.0 * first, "{first} -> {second}");
    assert_eq!(chain.results().comparisons.unwrap().key.voxel, second);
}

#[test]
fn objects_from_different_atlases_are_flagged() {
    let root = TempDir::new("chain-atlases");
    let obj_in = |sub: &str, atlas: Option<&str>| {
        let dir = root.join(sub);
        std::fs::create_dir_all(&dir).unwrap();
        if let Some(atlas) = atlas {
            write_scene(&dir, atlas);
        }
        write_pleiad_obj(
            &dir,
            "animal.obj",
            &[("fiber_tracts", uv_sphere(Vec3::ZERO, 20.0, 24, 48))],
        )
    };
    let now = Instant::now();
    let mut chain = Chain::stepped();
    assert!(!chain.atlas_mismatch());
    chain.open(Role::Wt, obj_in("a", Some("a")));
    chain.open(Role::Ko, obj_in("b", Some("b")));
    settle(&mut chain, &View::OVERLAY, now);
    assert!(chain.atlas_mismatch());
    for (ko, mismatch) in [
        (obj_in("a2", Some("a")), false),
        (obj_in("none", None), false),
        (obj_in("b2", Some("b")), true),
        (write_sphere(&root, "plain.stl", Vec3::ZERO, 20.0), false),
    ] {
        chain.open(Role::Ko, ko.clone());
        settle(&mut chain, &View::OVERLAY, now);
        assert_eq!(chain.object(Role::Ko).unwrap().path, ko);
        assert_eq!(chain.atlas_mismatch(), mismatch, "{}", ko.display());
    }
}

fn ko_centroid(chain: &Chain) -> glam::DVec3 {
    chain.object(Role::Ko).unwrap().volume_centroid
}

fn active(chain: &Chain) -> FitKind {
    chain.results().active_fit.expect("fitted").kind
}

fn compared_spheres(tag: &str, now: Instant) -> (Chain, TempDir) {
    let dir = TempDir::new(tag);
    let a = write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0);
    let b = write_sphere(&dir, "b.stl", Vec3::X, 22.0);
    (compared(a, b, now), dir)
}

#[test]
fn a_nudge_moves_ko_at_once_and_reaches_the_numbers_after_its_debounce() {
    let mut now = Instant::now();
    let (mut chain, _dir) = compared_spheres("chain-nudge", now);
    let before = chain.ko_model().unwrap();
    let numbers = Arc::clone(chain.results().comparisons.unwrap());
    let fits = *chain.results().fits.unwrap();
    let centroid = ko_centroid(&chain);
    let nudged_pose = |nudge: &Nudge| total_pose(&fits[FitKind::Rigid].pose, nudge, centroid);

    let nudge = Nudge {
        rot_deg: [0.0, 0.0, 10.0],
        shift: [4.0, 0.0, 0.0],
    };
    chain.set_nudge(FitKind::Rigid, nudge, now);
    assert_ne!(chain.ko_model().unwrap(), before, "KO follows at once");
    assert_eq!(chain.ko_model(), Some(nudged_pose(&nudge).to_mat4()));
    assert!(chain.recompare_pending());
    pump(&mut chain, &View::OVERLAY, now);
    assert!(chain.busy().is_empty(), "the numbers wait");
    assert!(Arc::ptr_eq(chain.results().comparisons.unwrap(), &numbers));

    assert!(chain.select_fit(FitKind::Scaled));
    assert_eq!(
        chain.ko_model(),
        Some(fits[FitKind::Scaled].pose.to_mat4()),
        "the nudge is Rigid's alone"
    );
    assert!(chain.select_fit(FitKind::Rigid));

    now += SETTLED;
    pump(&mut chain, &View::OVERLAY, now);
    assert_eq!(chain.busy(), [JobKind::Compare]);
    settle(&mut chain, &View::OVERLAY, now);
    let c = chain.results().comparisons.unwrap();
    assert_eq!(c.fit(FitKind::Rigid).unwrap().pose, nudged_pose(&nudge));
    assert_eq!(
        c.fit(FitKind::Scaled).unwrap().pose,
        fits[FitKind::Scaled].pose
    );
}

#[test]
fn a_nudge_turns_ko_about_its_aligned_centroid_in_x_y_z_order_then_shifts_it() {
    let now = Instant::now();
    let (mut chain, _dir) = compared_spheres("chain-nudge-pose", now);
    let fits = *chain.results().fits.unwrap();
    let nudge = Nudge {
        rot_deg: [12.5, -7.25, 30.0],
        shift: [1.5, -2.0, 4.0],
    };
    chain.set_nudge(FitKind::Scaled, nudge, now);

    let auto = fits[FitKind::Scaled].pose;
    let pivot = auto.apply_f64(ko_centroid(&chain));
    let [x, y, z] = nudge.rot_deg.map(|d| f64::from(d).to_radians());
    let rotation =
        DMat3::from_rotation_z(z) * DMat3::from_rotation_y(y) * DMat3::from_rotation_x(x);
    let turn_then_shift = Similarity {
        rotation,
        translation: pivot - rotation * pivot + DVec3::new(1.5, -2.0, 4.0),
        scale: 1.0,
    };
    assert_ne!(auto.scale, 1.0, "the pivot is found under a scaled fit");
    assert_eq!(
        chain.total_pose(FitKind::Scaled),
        Some(auto.then(&turn_then_shift))
    );
    assert_eq!(
        chain.total_pose(FitKind::Rigid),
        Some(fits[FitKind::Rigid].pose),
        "a fit with no nudge keeps its pose"
    );
}

#[test]
fn compare_failures_keep_their_words_for_the_active_fit_and_the_others() {
    let wt = prepare_mesh(PathBuf::from("wt"), cube(Vec3::ZERO, 40.0)).unwrap();
    let ko = prepare_mesh(PathBuf::from("ko"), cube(Vec3::splat(10.0), 20.0)).unwrap();
    let grid = compare_fit(&wt, &ko, &Similarity::IDENTITY, 1e-4)
        .err()
        .unwrap();
    assert_eq!(
        describe_error(&grid),
        "Grid would have 64002400030000128 cells; use a voxel size of at least 0.03187251"
    );
    assert_eq!(
        describe_inactive_fit_error(&grid),
        "the files' own coordinates are too far apart for one grid (64002400030000128 cells)"
    );

    let no_points = Prepared {
        mesh: Mesh::default(),
        ..prepare_mesh(PathBuf::from("ko"), cube(Vec3::ZERO, 20.0)).unwrap()
    };
    let index = compare_fit(&wt, &no_points, &Similarity::IDENTITY, 1.0)
        .err()
        .unwrap();
    assert_eq!(
        describe_error(&index),
        "indexing the aligned second surface: cannot index an empty mesh"
    );
    assert_eq!(describe_inactive_fit_error(&index), describe_error(&index));
}

#[test]
fn refine_starts_from_the_active_fit_s_pose_and_replaces_its_nudge() {
    let now = Instant::now();
    let (mut chain, _dir) = compared_spheres("chain-refine", now);
    let fits = *chain.results().fits.unwrap();
    let rigid_nudge = Nudge {
        rot_deg: [0.0; 3],
        shift: [6.0, 0.0, 0.0],
    };
    let scaled_nudge = Nudge {
        rot_deg: [0.0, 5.0, 0.0],
        shift: [0.0, 2.0, 0.0],
    };
    chain.set_nudge(FitKind::Rigid, rigid_nudge, now);
    chain.set_nudge(FitKind::Scaled, scaled_nudge, now);
    assert_eq!(active(&chain), FitKind::Rigid);
    assert!(chain.refine_enabled());
    chain.refine_from_here();
    assert_eq!(chain.busy(), [JobKind::Align]);
    assert!(!chain.refine_enabled(), "one refine at a time");

    settle(&mut chain, &View::OVERLAY, now);
    let refined = *chain.results().fits.unwrap();
    assert_eq!(refined[FitKind::Rigid].candidate, StartCandidate::Refined);
    assert_ne!(refined[FitKind::Rigid].pose, fits[FitKind::Rigid].pose);
    let moved = refined[FitKind::Rigid].pose.translation - fits[FitKind::Rigid].pose.translation;
    assert!(moved.length() < 1.0, "it starts from the nudged pose");
    assert_eq!(
        refined[FitKind::Scaled],
        fits[FitKind::Scaled],
        "the other fit"
    );
    assert!(!chain.active_nudged(), "the nudge is folded into the fit");
    assert_eq!(
        chain.ko_model(),
        Some(refined[FitKind::Rigid].pose.to_mat4())
    );
    let scaled = total_pose(
        &fits[FitKind::Scaled].pose,
        &scaled_nudge,
        ko_centroid(&chain),
    );
    assert_eq!(
        chain.total_pose(FitKind::Scaled),
        Some(scaled),
        "and its nudge"
    );

    let c = chain.results().comparisons.unwrap();
    assert_eq!(
        c.fit(FitKind::Rigid).unwrap().pose,
        refined[FitKind::Rigid].pose
    );
    assert_eq!(c.fit(FitKind::Scaled).unwrap().pose, scaled);

    assert!(chain.select_fit(FitKind::Scaled));
    chain.reset_nudge(now);
    assert_eq!(
        chain.total_pose(FitKind::Scaled),
        Some(fits[FitKind::Scaled].pose)
    );
}

#[test]
fn a_nudge_drops_the_refine_running_under_it() {
    let mut now = Instant::now();
    let (mut chain, _dir) = compared_spheres("chain-refine-dropped", now);
    let fits = *chain.results().fits.unwrap();
    chain.refine_from_here();
    let nudge = Nudge {
        shift: [3.0, 0.0, 0.0],
        ..Nudge::default()
    };
    chain.set_nudge(FitKind::Rigid, nudge, now);
    now += SETTLED;
    settle(&mut chain, &View::OVERLAY, now);

    assert_eq!(
        chain.results().fits.unwrap()[FitKind::Rigid],
        fits[FitKind::Rigid]
    );
    let nudged = total_pose(&fits[FitKind::Rigid].pose, &nudge, ko_centroid(&chain));
    assert_eq!(
        chain.total_pose(FitKind::Rigid),
        Some(nudged),
        "the newer nudge stays"
    );
    let c = chain.results().comparisons.unwrap();
    assert_eq!(
        c.fit(FitKind::Rigid).unwrap().pose,
        nudged,
        "and is compared"
    );
    assert!(!chain.recompare_pending() && chain.results().compare_error.is_none());
}

#[test]
fn a_coarse_voxel_warns_and_one_too_fine_for_the_grid_is_refused() {
    let dir = TempDir::new("chain-voxel-limits");
    let s = write_sphere(&dir, "s.stl", Vec3::ZERO, 20.0);
    let now = Instant::now();
    let mut chain = compared(s.clone(), s, now);
    let default =
        crate::grid::default_voxel(chain.object(Role::Wt).unwrap().mesh.mean_wall_thickness());
    assert_eq!(chain.current_voxel(), Some(default));
    assert_eq!(chain.voxel_warning(), None, "the default resolves the wall");

    chain.set_voxel(1e6, now);
    assert_eq!(chain.results().voxel_error, None);
    assert_eq!(chain.current_voxel(), Some(4.0 * default), "clamped");
    assert!(chain.recompare_pending());
    assert_eq!(
        chain.voxel_warning(),
        Some("Voxel size exceeds one fifth of the wall thickness; overlap numbers will be unreliable.")
    );
    let grid = chain.results().grid.unwrap().as_ref().unwrap();
    assert!(grid.dims.iter().all(|&d| d >= 5), "{:?}", grid.dims);
    chain.set_voxel(default, now);
    assert_eq!(chain.voxel_warning(), None);

    let numbers = Arc::clone(chain.results().comparisons.unwrap());
    let far = Nudge {
        shift: [1e7, 0.0, 0.0],
        ..Nudge::default()
    };
    chain.set_nudge(FitKind::Rigid, far, now);
    chain.set_voxel(0.5 * default, now);
    let error = chain.results().voxel_error.unwrap();
    assert!(matches!(error, GridError::TooLarge { .. }), "{error}");
    assert!(
        error.to_string().contains("use a voxel size of at least"),
        "{error}"
    );
    assert_eq!(
        chain.current_voxel(),
        Some(default),
        "the refused voxel is not taken"
    );
    assert!(Arc::ptr_eq(chain.results().comparisons.unwrap(), &numbers));

    chain.reset_nudge(now);
    chain.set_voxel(default, now);
    assert_eq!(chain.results().voxel_error, None);
}

#[test]
fn the_centroid_offsets_match_the_metric_and_follow_a_nudge() {
    let now = Instant::now();
    let (mut chain, _dir) = compared_spheres("chain-centroid", now);
    let metric = row(&chain, "fit_centroid_offset");
    let live = chain.centroid_offsets().unwrap();
    for kind in [FitKind::Rigid, FitKind::Scaled] {
        let off = (live[kind] - metric[kind].unwrap()).abs();
        assert!(off < 1e-6, "{kind:?}: {live:?} vs {metric:?}");
    }
    let shift = Nudge {
        shift: [0.0, 30.0, 0.0],
        ..Nudge::default()
    };
    chain.set_nudge(FitKind::Rigid, shift, now);
    let nudged = chain.centroid_offsets().unwrap();
    assert!(nudged[FitKind::Rigid] > 29.0, "{nudged:?}");
    assert_eq!(nudged[FitKind::Scaled], live[FitKind::Scaled]);
}

fn cubes_apart(dir: &TempDir) -> (PathBuf, PathBuf) {
    let (wt, ko) = (dir.join("wt.stl"), dir.join("ko.stl"));
    write_stl_binary(&wt, &cube(Vec3::ZERO, 20.0)).unwrap();
    write_stl_binary(&ko, &cube(Vec3::splat(1e6), 20.0)).unwrap();
    (wt, ko)
}

#[test]
fn a_fit_whose_grid_fails_is_unavailable_and_the_others_still_compare() {
    let dir = TempDir::new("chain-as-exported-apart");
    let (wt, ko) = cubes_apart(&dir);
    let mut now = Instant::now();
    let mut chain = compared(wt, ko.clone(), now);
    let c = chain.results().comparisons.unwrap();
    assert!(c.fit(FitKind::Rigid).is_some() && c.fit(FitKind::Scaled).is_some());
    let reason = c
        .unavailable(FitKind::AsExported)
        .expect("no grid as exported");
    assert!(
        reason.contains("the files' own coordinates are too far apart for one grid ("),
        "{reason}"
    );
    assert!(
        !reason.contains("voxel size"),
        "no advice for a fit not shown: {reason}"
    );
    assert_eq!(chain.results().compare_error, None);
    assert!(row(&chain, "dice")[FitKind::Rigid].unwrap() > 0.9);
    assert_eq!(
        row(&chain, "dice")[FitKind::AsExported],
        None,
        "its column is empty"
    );
    let reason = reason.to_string();

    assert!(!chain.select_fit(FitKind::AsExported));
    assert_eq!(active(&chain), FitKind::Rigid);
    assert_eq!(
        chain.fit_unavailable(FitKind::AsExported),
        Some(reason.as_str())
    );
    assert_eq!(chain.fit_unavailable(FitKind::Scaled), None);
    assert!(chain.select_fit(FitKind::Scaled));
    assert_eq!(active(&chain), FitKind::Scaled);

    chain.restore_fit(FitKind::AsExported);
    assert_eq!(active(&chain), FitKind::Rigid);
    assert_eq!(
        chain.results().fit_note.map(String::from),
        Some(format!(
            "As exported is not available ({reason}); showing Rigid."
        ))
    );
    assert!(chain.select_fit(FitKind::Scaled));
    assert_eq!(chain.results().fit_note, None);

    chain.open(Role::Ko, ko);
    pump(&mut chain, &View::OVERLAY, now);
    assert!(chain.results().comparisons.is_none());
    chain.restore_fit(FitKind::AsExported);
    now += SETTLED;
    settle(&mut chain, &View::OVERLAY, now);
    assert_eq!(active(&chain), FitKind::Rigid);
    let own = chain.fit_unavailable(FitKind::AsExported).unwrap();
    assert!(own.contains("use a voxel size of at least"), "{own}");
    let note = chain.results().fit_note.unwrap();
    assert_eq!(
        note,
        format!("As exported is not available ({own}); showing Rigid.")
    );
}

#[test]
fn an_unavailable_active_fit_gives_way_to_the_first_available_one() {
    let dir = TempDir::new("chain-first-available");
    let a = write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0);
    let mut now = Instant::now();
    let mut chain = compared(a.clone(), a.clone(), now);
    let far = Nudge {
        shift: [1e7, 0.0, 0.0],
        ..Nudge::default()
    };
    chain.set_nudge(FitKind::Rigid, far, now);
    now += SETTLED;
    settle(&mut chain, &View::OVERLAY, now);
    assert_eq!(active(&chain), FitKind::Scaled);
    let why = chain.fit_unavailable(FitKind::Rigid).unwrap().to_string();
    let note = format!("Rigid is not available ({why}); showing Scaled.");
    assert_eq!(chain.results().fit_note, Some(note.as_str()));
    pump(&mut chain, &View::OVERLAY, now);
    assert_eq!(chain.results().fit_note, Some(note.as_str()), "it stays");
    assert!(chain.select_fit(FitKind::AsExported));
    assert_eq!(chain.results().fit_note, None, "until the user picks a fit");

    chain.restore_fit(FitKind::Rigid);
    assert_eq!(active(&chain), FitKind::Scaled);
    assert_eq!(chain.results().fit_note, Some(note.as_str()));
    chain.open(Role::Ko, a);
    pump(&mut chain, &View::OVERLAY, now);
    assert_eq!(
        chain.results().fit_note,
        None,
        "a new pair starts without it"
    );
}

#[test]
fn as_exported_keeps_the_files_coordinates_and_cannot_be_refined() {
    let dir = TempDir::new("chain-as-exported");
    let a = write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0);
    let b = write_sphere(&dir, "b.stl", Vec3::new(5.0, 0.0, 0.0), 20.0);
    let now = Instant::now();
    let mut chain = compared(a, b, now);
    let fits = *chain.results().fits.unwrap();
    assert_eq!(fits[FitKind::AsExported].kind, FitKind::AsExported);
    assert_eq!(fits[FitKind::AsExported].pose, Similarity::IDENTITY);
    let c = chain.results().comparisons.unwrap();
    let as_exported = c.fit(FitKind::AsExported).expect("as exported compares");
    assert_eq!(as_exported.pose, Similarity::IDENTITY);
    assert!(
        0.5 < as_exported.dice && as_exported.dice < 1.0,
        "{}",
        as_exported.dice
    );
    assert!(c.fit(FitKind::Rigid).unwrap().dice > as_exported.dice);
    assert_eq!(
        row(&chain, "dice")[FitKind::AsExported],
        Some(as_exported.dice)
    );

    assert!(refine_available(FitKind::Rigid) && refine_available(FitKind::Scaled));
    assert!(!refine_available(FitKind::AsExported));
    assert!(chain.refine_enabled());
    assert!(chain.select_fit(FitKind::AsExported));
    assert!(!chain.refine_enabled());
    chain.refine_from_here();
    assert!(chain.busy().is_empty(), "no refine runs for As exported");
    assert_eq!(chain.ko_model(), Some(Mat4::IDENTITY));

    settle(&mut chain, &View::NESTED, now);
    assert_eq!(chain.results().nested.unwrap().fit, FitKind::AsExported);
}

#[test]
fn steady_nudging_ends_compared_at_the_last_nudge() {
    let mut now = Instant::now();
    let (mut chain, _dir) = compared_spheres("chain-steady-nudging", now);
    settle(&mut chain, &View::NESTED, now);
    for i in 1..=12 {
        let nudge = Nudge {
            shift: [i as f32, 0.0, 0.0],
            ..Nudge::default()
        };
        chain.set_nudge(FitKind::Rigid, nudge, now);
        now += SETTLED;
        if i % 4 == 0 {
            chain.run_started();
        }
        chain.pump(now, |chain, _| View::NESTED.demand(chain));
    }
    settle(&mut chain, &View::NESTED, now);
    let c = chain.results().comparisons.unwrap();
    assert_eq!(
        c.fit(FitKind::Rigid).unwrap().pose,
        chain.total_pose(FitKind::Rigid).unwrap()
    );
    assert!(chain.results().nested.is_some());
}

#[test]
#[ignore = "needs the example STL; run scripts/run-example-tests.sh"]
fn nudge_and_refine_of_the_example() {
    let path = example_stl().expect("example STL not found");
    let mut now = Instant::now();
    let mut chain = compared(path.clone(), path, now);
    assert!(row(&chain, "dice")[FitKind::Rigid].unwrap() > 0.999);

    let shift = Nudge {
        shift: [30.0, 0.0, 0.0],
        ..Nudge::default()
    };
    chain.set_nudge(FitKind::Rigid, shift, now);
    now += SETTLED;
    settle(&mut chain, &View::OVERLAY, now);
    assert_eq!(chain.results().compare_error, None);
    let nudged = row(&chain, "dice")[FitKind::Rigid].unwrap();
    eprintln!("rigid Dice after a 30-unit nudge: {nudged:.6}");
    assert!(nudged < 0.99, "nudged Dice {nudged}");

    chain.refine_from_here();
    settle(&mut chain, &View::OVERLAY, now);
    assert_eq!(chain.results().compare_error, None);
    let refined = row(&chain, "dice")[FitKind::Rigid].unwrap();
    eprintln!("rigid Dice after Refine from here: {refined:.6}");
    assert!(refined > 0.999, "refined Dice {refined}");
    let fit = chain.results().fits.unwrap()[FitKind::Rigid];
    assert_eq!(fit.candidate, StartCandidate::Refined);
    assert_eq!(
        chain.total_pose(FitKind::Rigid),
        Some(fit.pose),
        "the nudge is folded in"
    );
}

fn two_tetra_obj(dir: &Path, name: &str) -> PathBuf {
    let parts = [
        ("first_part", tetra(Vec3::ZERO, 10.0)),
        ("second_—_part", tetra(Vec3::splat(50.0), 12.0)),
    ];
    write_pleiad_obj(dir, name, &parts)
}

fn pair_with_two_region_wt(dir: &Path, now: Instant) -> Chain {
    let parts = [
        ("small", uv_sphere(Vec3::ZERO, 20.0, 24, 48)),
        ("large", uv_sphere(Vec3::new(200.0, 0.0, 0.0), 24.0, 24, 48)),
    ];
    let mut chain = Chain::stepped();
    chain.open(Role::Wt, write_pleiad_obj(dir, "regions.obj", &parts));
    chain.open(Role::Ko, write_sphere(dir, "ko.stl", Vec3::ZERO, 20.0));
    settle(&mut chain, &View::OVERLAY, now);
    chain.choose_region(Role::Wt, 0);
    settle(&mut chain, &View::OVERLAY, now);
    assert!(chain.results().comparisons.is_some());
    chain
}

fn assert_pair_hidden(chain: &Chain, after: &str) {
    let results = chain.results();
    assert!(results.fits.is_none(), "after {after}: no fits");
    assert!(results.comparisons.is_none(), "after {after}: no numbers");
    assert!(
        results.nested.is_none(),
        "after {after}: no nested surfaces"
    );
    assert!(
        chain.shown()[Role::Ko].is_none(),
        "after {after}: KO hidden"
    );
}

#[test]
fn a_multi_region_obj_waits_for_a_region_and_can_change_it() {
    let dir = TempDir::new("chain-multi-region");
    let obj = two_tetra_obj(&dir, "two.obj");
    let now = Instant::now();
    let mut chain = Chain::stepped();
    chain.open(Role::Wt, obj.clone());
    settle(&mut chain, &View::OVERLAY, now);
    let choice = chain.region_choices()[Role::Wt].as_ref().expect("a picker");
    assert_eq!(choice.regions.len(), 2);
    assert_eq!(choice.sizes[1], Vec3::splat(12.0));
    assert!(
        chain.object(Role::Wt).is_none(),
        "nothing loads before a pick"
    );
    assert!(chain.region_choices()[Role::Ko].is_none());
    assert_eq!(chain.opening_file(Role::Wt), Some(obj.as_path()));

    chain.choose_region(Role::Wt, 1);
    assert!(
        chain.region_choices()[Role::Wt].is_none(),
        "the picker closes"
    );
    settle(&mut chain, &View::OVERLAY, now);
    let wt = Arc::clone(chain.object(Role::Wt).unwrap());
    assert_eq!(wt.region.as_deref(), Some("second_—_part"));
    assert_eq!(wt.mesh.bounds().unwrap().0, Vec3::splat(50.0));
    assert_eq!(wt.path, obj);
    assert!(chain.can_change_region(Role::Wt));
    assert!(!chain.can_change_region(Role::Ko));

    chain.change_region(Role::Wt);
    let choice = chain.region_choices()[Role::Wt]
        .as_ref()
        .expect("the picker again");
    assert_eq!(choice.regions.len(), 2);
    assert!(chain.busy().is_empty(), "no re-read of the file");
    chain.cancel_region_choice(Role::Wt);
    pump(&mut chain, &View::OVERLAY, now);
    assert!(chain.region_choices()[Role::Wt].is_none());
    assert!(Arc::ptr_eq(chain.object(Role::Wt).unwrap(), &wt));
}

#[test]
fn a_single_region_obj_loads_at_once() {
    let dir = TempDir::new("chain-single-region");
    let parts = [("only_one", tetra(Vec3::ZERO, 10.0))];
    let now = Instant::now();
    let mut chain = Chain::stepped();
    chain.open(Role::Wt, write_pleiad_obj(&dir, "one.obj", &parts));
    settle(&mut chain, &View::OVERLAY, now);
    assert!(chain.region_choices().iter().all(Option::is_none));
    let wt = chain.object(Role::Wt).unwrap();
    assert_eq!(wt.region.as_deref(), Some("only_one"));
    assert!(wt.scene.is_none());
    assert!(!chain.can_change_region(Role::Wt));
}

#[test]
fn cancelling_a_picker_keeps_the_object_and_its_results() {
    let dir = TempDir::new("chain-cancel-keeps");
    let now = Instant::now();
    let mut chain = pair_with_two_region_wt(&dir, now);
    let wt = Arc::clone(chain.object(Role::Wt).unwrap());
    let poses = chain.results().fits.unwrap().map(|f| f.pose);
    let numbers = Arc::clone(chain.results().comparisons.unwrap());

    let other = two_tetra_obj(&dir, "other.obj");
    chain.open(Role::Wt, other.clone());
    settle(&mut chain, &View::OVERLAY, now);
    assert_eq!(
        chain.region_choices()[Role::Wt].as_ref().unwrap().path,
        other
    );
    chain.cancel_region_choice(Role::Wt);
    settle(&mut chain, &View::OVERLAY, now);
    assert!(Arc::ptr_eq(chain.object(Role::Wt).unwrap(), &wt));
    assert_eq!(chain.results().fits.unwrap().map(|f| f.pose), poses);
    assert!(Arc::ptr_eq(chain.results().comparisons.unwrap(), &numbers));
    assert!(chain.busy().is_empty(), "nothing was rebuilt");
}

#[test]
fn a_cancelled_region_change_gives_the_old_pair_back() {
    let dir = TempDir::new("chain-cancel-gives-back");
    let now = Instant::now();
    let mut chain = pair_with_two_region_wt(&dir, now);
    settle(&mut chain, &View::NESTED, now);
    let numbers = Arc::clone(chain.results().comparisons.unwrap());

    chain.change_region(Role::Wt);
    chain.choose_region(Role::Wt, 1);
    assert_pair_hidden(&chain, "choosing another region");
    let other = two_tetra_obj(&dir, "other.obj");
    chain.open(Role::Wt, other.clone());
    settle(&mut chain, &View::NESTED, now);
    assert_eq!(
        chain.region_choices()[Role::Wt].as_ref().unwrap().path,
        other
    );
    chain.cancel_region_choice(Role::Wt);
    pump(&mut chain, &View::NESTED, now);
    let results = chain.results();
    assert!(
        Arc::ptr_eq(results.comparisons.unwrap(), &numbers),
        "not computed again"
    );
    assert!(results.nested.is_some() && chain.shown()[Role::Ko].is_some());
    assert_eq!(
        chain.object(Role::Wt).unwrap().region.as_deref(),
        Some("small")
    );
}

#[test]
fn a_failed_region_change_gives_the_old_pair_back() {
    let dir = TempDir::new("chain-failed-gives-back");
    let now = Instant::now();
    let mut chain = pair_with_two_region_wt(&dir, now);
    let wt = Arc::clone(chain.object(Role::Wt).unwrap());
    let numbers = Arc::clone(chain.results().comparisons.unwrap());
    let junk = dir.join("junk.stl");
    std::fs::write(&junk, "this is not an stl").unwrap();

    chain.change_region(Role::Wt);
    chain.choose_region(Role::Wt, 1);
    chain.open(Role::Wt, junk.clone());
    assert_pair_hidden(&chain, "choosing another region");
    settle(&mut chain, &View::OVERLAY, now);
    assert!(chain.results().file_errors[Role::Wt].is_some());
    assert!(Arc::ptr_eq(chain.object(Role::Wt).unwrap(), &wt));
    assert!(Arc::ptr_eq(chain.results().comparisons.unwrap(), &numbers));
    assert!(chain.shown()[Role::Ko].is_some());

    chain.open(Role::Wt, junk);
    assert!(chain.busy().contains(&JobKind::LoadWt));
    assert!(Arc::ptr_eq(chain.results().comparisons.unwrap(), &numbers));
    settle(&mut chain, &View::OVERLAY, now);

    chain.change_region(Role::Wt);
    chain.panic_next(JobKind::LoadWt);
    chain.choose_region(Role::Wt, 1);
    assert_pair_hidden(&chain, "choosing another region again");
    settle(&mut chain, &View::OVERLAY, now);
    let error = chain.results().file_errors[Role::Wt].clone().unwrap();
    assert!(
        error.starts_with("Phenomesh failed while reading this file (injected failure)."),
        "{error}"
    );
    assert!(Arc::ptr_eq(chain.object(Role::Wt).unwrap(), &wt));
    assert!(Arc::ptr_eq(chain.results().comparisons.unwrap(), &numbers));
    assert!(chain.busy().is_empty(), "nothing was computed again");
}

#[test]
fn a_failed_region_change_while_aligning_still_ends_with_the_pair_compared() {
    let dir = TempDir::new("chain-failed-while-aligning");
    let now = Instant::now();
    let mut chain = pair_with_two_region_wt(&dir, now);
    let wt = Arc::clone(chain.object(Role::Wt).unwrap());
    chain.open(Role::Ko, write_sphere(&dir, "ko2.stl", Vec3::ZERO, 20.0));
    pump(&mut chain, &View::OVERLAY, now);
    assert_eq!(file_name(&chain, Role::Ko).as_deref(), Some("ko2.stl"));
    assert_eq!(chain.busy(), [JobKind::Align]);

    chain.change_region(Role::Wt);
    chain.panic_next(JobKind::LoadWt);
    chain.choose_region(Role::Wt, 1);
    settle(&mut chain, &View::OVERLAY, now);
    assert!(chain.results().file_errors[Role::Wt].is_some());
    assert!(Arc::ptr_eq(chain.object(Role::Wt).unwrap(), &wt));
    let ko = chain.object(Role::Ko).unwrap();
    assert!(chain.results().comparisons.unwrap().key.pair == Pair::of(&wt, ko));
    assert!((row(&chain, "dice")[FitKind::Rigid].unwrap() - 1.0).abs() < 1e-9);
}

#[test]
#[ignore = "needs the example OBJ; run scripts/run-example-tests.sh"]
fn example_obj_first_region_vs_itself() {
    let path = example_obj().expect("example OBJ not found");
    let now = Instant::now();
    let mut chain = Chain::stepped();
    chain.open(Role::Wt, path.clone());
    chain.open(Role::Ko, path);
    settle(&mut chain, &View::OVERLAY, now);
    assert!(chain.results().file_errors.iter().all(Option::is_none));
    let mut first = None;
    for role in [Role::Wt, Role::Ko] {
        if let Some(choice) = chain.region_choices()[role].as_ref() {
            assert!(choice.regions.len() > 1);
            first = Some(choice.regions[0].name.clone());
            chain.choose_region(role, 0);
        }
    }
    settle(&mut chain, &View::OVERLAY, now);
    let results = chain.results();
    assert_eq!(results.compare_error, None);
    assert!(results.file_errors.iter().all(Option::is_none));
    let (wt, ko) = (
        chain.object(Role::Wt).unwrap(),
        chain.object(Role::Ko).unwrap(),
    );
    assert_eq!(wt.region, ko.region, "the same region on both sides");
    if let Some(first) = first {
        assert_eq!(wt.region.as_deref(), Some(first.as_str()));
    }
    assert!(wt.scene.is_some(), "scene.json beside the example");
    assert!(!chain.atlas_mismatch());
    let dice = row(&chain, "dice");
    for kind in [FitKind::AsExported, FitKind::Rigid] {
        assert!(
            dice[kind].unwrap() > 0.999,
            "{kind:?} dice {:?}",
            dice[kind]
        );
    }
}

const WT_RADIUS: f32 = 20.0;

fn nested_pair(tag: &str, center: Vec3, r: f32, now: Instant) -> (Chain, TempDir) {
    let dir = TempDir::new(tag);
    let a = write_sphere(&dir, "a.stl", Vec3::ZERO, WT_RADIUS);
    let b = write_sphere(&dir, "b.stl", center, r);
    let mut chain = compared(a, b, now);
    settle(&mut chain, &View::NESTED, now);
    assert!(chain.results().nested.is_some());
    (chain, dir)
}

fn nested(chain: &Chain) -> &NestedState {
    chain.results().nested.expect("nested surfaces shown")
}

fn current_strands<'a>(chain: &'a Chain, view: &View) -> Option<&'a Glyphs> {
    let spacing = view.demand(chain).glyph_spacing;
    let glyphs = chain.glyphs_at(spacing)?;
    let n = nested(chain);
    let c = chain
        .results()
        .comparisons
        .expect("strands without comparisons");
    assert_eq!(n.fit, active(chain), "strands of another fit");
    assert!(n.comparisons.is_current(c), "strands of older comparisons");
    assert_eq!(
        Some(c.key.voxel),
        chain.current_voxel(),
        "strands of an older voxel"
    );
    assert_eq!(Some(glyphs.spacing), spacing, "strands of another spacing");
    Some(glyphs)
}

#[test]
fn nested_surfaces_are_built_for_the_active_fit_only_and_follow_it() {
    let now = Instant::now();
    let (mut chain, dir) = nested_pair("chain-nested-fit", Vec3::X, 22.0, now);
    let n = nested(&chain);
    assert_eq!(n.fit, FitKind::Rigid);
    assert!(!n.surfaces.union.is_empty());
    let union = &n.surfaces.union;
    assert_eq!(union.normals().len(), union.mesh().positions.len());
    assert_eq!(
        n.intersection_normals.len(),
        n.surfaces.intersection.positions.len()
    );

    assert!(chain.select_fit(FitKind::Scaled));
    assert!(
        chain.results().nested.is_none(),
        "Rigid's never stand in for Scaled's"
    );
    pump(&mut chain, &View::NESTED, now);
    assert!(chain.results().nested.is_none());
    assert_eq!(chain.busy(), [JobKind::Nested]);
    settle(&mut chain, &View::NESTED, now);
    assert_eq!(nested(&chain).fit, FitKind::Scaled);

    chain.open(Role::Ko, dir.join("b.stl"));
    pump(&mut chain, &View::NESTED, now);
    assert!(chain.results().nested.is_none(), "a new KO drops them");
}

#[test]
fn a_build_for_an_outdated_fit_or_comparison_never_shows() {
    let mut now = Instant::now();
    let (mut chain, _dir) = compared_spheres("chain-nested-stale", now);
    let assert_current = |chain: &Chain, after: &str| {
        if let Some(n) = chain.results().nested {
            assert_eq!(n.fit, active(chain), "after {after}: another fit's");
            let c = chain.results().comparisons.unwrap();
            assert!(
                n.comparisons.is_current(c),
                "after {after}: older comparisons'"
            );
        }
    };

    pump(&mut chain, &View::NESTED, now);
    assert_eq!(chain.busy(), [JobKind::Nested]);
    assert!(chain.select_fit(FitKind::Scaled));
    pump(&mut chain, &View::NESTED, now);
    assert!(chain.results().nested.is_none(), "Rigid's build");
    settle(&mut chain, &View::NESTED, now);
    assert_eq!(nested(&chain).fit, FitKind::Scaled);

    chain.set_voxel(1.1 * chain.current_voxel().unwrap(), now);
    assert!(chain.select_fit(FitKind::Rigid));
    now += SETTLED;
    pump(&mut chain, &View::NESTED, now);
    assert_eq!(chain.busy(), [JobKind::Compare, JobKind::Nested]);
    for _ in 0..100 {
        pump(&mut chain, &View::NESTED, now);
        assert_current(&chain, "a pump");
        if chain.busy().is_empty() {
            break;
        }
    }
    assert_eq!(nested(&chain).fit, FitKind::Rigid);
}

#[test]
fn a_build_finishing_for_the_old_fit_starts_nothing_on_its_surfaces() {
    let mut now = Instant::now();
    let (mut chain, _dir) = compared_spheres("chain-late-nested", now);
    let smoothed = View {
        smoothing: true,
        max_gap_walls: 1.5,
        ..View::NESTED
    };
    let overlay = View {
        nested: false,
        ..smoothed
    };
    settle(&mut chain, &overlay, now);
    pump(&mut chain, &smoothed, now);
    assert_eq!(chain.busy(), [JobKind::Nested]);

    chain.request_nested_rebuild(now);
    assert!(chain.select_fit(FitKind::Scaled));
    now += SETTLED;
    pump(&mut chain, &smoothed, now);
    assert_eq!(
        chain.busy(),
        [JobKind::Nested],
        "jobs started on the Rigid build's surfaces"
    );
    settle(&mut chain, &smoothed, now);
    assert_eq!(nested(&chain).fit, FitKind::Scaled);
}

#[test]
fn nested_surfaces_are_built_only_while_the_view_asks_for_them() {
    let mut now = Instant::now();
    let (mut chain, _dir) = compared_spheres("chain-nested-demand", now);
    for _ in 0..5 {
        pump(&mut chain, &View::OVERLAY, now);
    }
    assert!(chain.results().nested.is_none() && chain.busy().is_empty());

    pump(&mut chain, &View::NESTED, now);
    assert_eq!(chain.busy(), [JobKind::Nested]);
    settle(&mut chain, &View::NESTED, now);
    pump(&mut chain, &View::OVERLAY, now);
    assert!(
        chain.results().nested.is_some(),
        "kept while they are current"
    );

    chain.set_voxel(1.1 * chain.current_voxel().unwrap(), now);
    now += SETTLED;
    for _ in 0..100 {
        pump(&mut chain, &View::OVERLAY, now);
        assert!(
            !chain.busy().contains(&JobKind::Nested),
            "not shown, not built"
        );
        if chain.busy().is_empty() {
            break;
        }
    }
    assert!(
        chain.results().nested.is_none(),
        "the new comparisons have none yet"
    );
    settle(&mut chain, &View::NESTED, now);
    assert!(chain.results().nested.is_some());
}

#[test]
fn each_result_starts_what_it_unblocks_in_the_pump_that_applies_it() {
    let view = View {
        smoothing: true,
        ..View::NESTED
    };
    let assert_everything_shown = |chain: &Chain, after: &str| {
        let demand = view.demand(chain);
        let n = chain.results().nested.expect(after);
        assert!(
            chain.glyphs_at(demand.glyph_spacing).is_some(),
            "{after}: strands"
        );
        assert!(chain.crosses_for(&demand).is_some(), "{after}: crosses");
        assert!(
            chain.smoothed_nested_of(&n.surfaces).is_some(),
            "{after}: smoothed nested surfaces"
        );
        for role in [Role::Wt, Role::Ko] {
            assert!(
                chain.smoothed_object(role).is_some(),
                "{after}: smoothed {role:?}"
            );
        }
    };
    let mut now = Instant::now();
    let (mut chain, _dir) = compared_spheres("chain-one-pump-per-result", now);
    settle(&mut chain, &view, now);
    assert_everything_shown(&chain, "smoothing on");

    let nudge = Nudge {
        shift: [2.0, 0.0, 0.0],
        ..Nudge::default()
    };
    chain.set_nudge(FitKind::Rigid, nudge, now);
    now += SETTLED;
    settle(&mut chain, &view, now);
    assert_everything_shown(&chain, "a nudge");

    chain.set_voxel(1.2 * chain.current_voxel().unwrap(), now);
    now += SETTLED;
    settle(&mut chain, &view, now);
    assert_everything_shown(&chain, "a coarser voxel");
}

#[test]
fn a_glyph_spacing_change_rebuilds_only_the_glyphs_after_its_debounce() {
    let mut now = Instant::now();
    let (mut chain, _dir) = nested_pair("chain-glyph-spacing", Vec3::X, 22.0, now);
    let n = nested(&chain);
    assert!(matches!(
        *n.surfaces.flow,
        crate::flow::FlowOutcome::Ready(_)
    ));
    let surfaces = Arc::clone(&n.surfaces);
    let (flow, seeds) = (Arc::clone(&n.surfaces.flow), Arc::clone(&n.glyphs.seeds));
    let strands = n.glyphs.strands.lines.len();
    let numbers = Arc::clone(chain.results().comparisons.unwrap());
    assert!(current_strands(&chain, &View::NESTED).is_some());

    let sparser = View {
        glyph_spacing_voxels: 3.0 * View::NESTED.glyph_spacing_voxels,
        ..View::NESTED
    };
    assert!(
        current_strands(&chain, &sparser).is_none(),
        "the old spacing's"
    );
    chain.request_nested_rebuild(now);
    pump(&mut chain, &sparser, now);
    assert!(chain.busy().is_empty() && chain.settling(), "it waits");
    now += SETTLED;
    pump(&mut chain, &sparser, now);
    assert_eq!(chain.busy(), [JobKind::Nested]);
    assert!(
        chain.results().nested.is_some(),
        "the surfaces stay meanwhile"
    );
    settle(&mut chain, &sparser, now);

    let n = nested(&chain);
    let glyphs = current_strands(&chain, &sparser).expect("the new spacing's");
    assert!(
        glyphs.strands.lines.len() < strands,
        "fewer at 3× the spacing"
    );
    assert!(!Arc::ptr_eq(&glyphs.seeds, &seeds) && glyphs.seeds.len() < seeds.len());
    assert!(Arc::ptr_eq(&n.surfaces, &surfaces), "the same surfaces");
    assert!(Arc::ptr_eq(&n.surfaces.flow, &flow), "and flow");
    assert!(Arc::ptr_eq(chain.results().comparisons.unwrap(), &numbers));
}

#[test]
fn a_max_gap_change_refilters_the_same_seeds_and_keeps_the_strands_drawn() {
    let now = Instant::now();
    let (mut chain, _dir) = nested_pair("chain-max-gap", Vec3::ZERO, WT_RADIUS + 15.0, now);
    let wall = chain.wt_wall().unwrap() as f32;
    let glyphs = current_strands(&chain, &View::NESTED).expect("strands");
    let (seeds, flow) = (
        Arc::clone(&glyphs.seeds),
        Arc::clone(&nested(&chain).surfaces.flow),
    );
    let before = glyphs.strands.lines.len();
    assert!(before > 0);
    assert_eq!(glyphs.strands.max_gap, 3.0 * wall);

    let tighter = View {
        max_gap_walls: 0.5,
        ..View::NESTED
    };
    pump(&mut chain, &tighter, now);
    assert_eq!(chain.busy(), [JobKind::Strands], "no Nested job");
    let kept = current_strands(&chain, &tighter).expect("drawn while they refilter");
    assert_eq!(kept.strands.lines.len(), before);
    settle(&mut chain, &tighter, now);
    let glyphs = current_strands(&chain, &tighter).unwrap();
    assert_eq!(glyphs.strands.max_gap, 0.5 * wall);
    assert!(glyphs.strands.lines.len() < before, "fewer at half a wall");
    assert!(Arc::ptr_eq(&glyphs.seeds, &seeds), "the same seeds");
    assert!(
        Arc::ptr_eq(&nested(&chain).surfaces.flow, &flow),
        "the same flow"
    );

    let sparser = View {
        glyph_spacing_voxels: 2.0 * tighter.glyph_spacing_voxels,
        ..tighter
    };
    assert!(
        current_strands(&chain, &sparser).is_none(),
        "another spacing's"
    );
    assert!(chain.select_fit(FitKind::Scaled));
    assert!(current_strands(&chain, &tighter).is_none(), "another fit's");
}

#[test]
fn strands_refiltered_from_older_seeds_never_land_on_newer_ones() {
    let mut now = Instant::now();
    let (mut chain, _dir) = nested_pair("chain-late-strands", Vec3::ZERO, WT_RADIUS + 15.0, now);
    let tighter = View {
        max_gap_walls: 1.5,
        ..View::NESTED
    };
    chain.hold(JobKind::Strands, true);
    pump(&mut chain, &tighter, now);
    assert_eq!(chain.busy(), [JobKind::Strands]);

    let denser = View {
        glyph_spacing_voxels: 0.5 * tighter.glyph_spacing_voxels,
        ..tighter
    };
    chain.request_nested_rebuild(now);
    now += SETTLED;
    for _ in 0..10 {
        pump(&mut chain, &denser, now);
    }
    let glyphs = current_strands(&chain, &denser).expect("the new seeds' strands");
    assert!(!glyphs.strands.lines.is_empty());
    let (seeds, lines) = (Arc::clone(&glyphs.seeds), glyphs.strands.lines.len());
    assert_eq!(
        chain.busy(),
        [JobKind::Strands],
        "only the old refilter runs"
    );

    chain.hold(JobKind::Strands, false);
    settle(&mut chain, &denser, now);
    let glyphs = current_strands(&chain, &denser).unwrap();
    assert!(Arc::ptr_eq(&glyphs.seeds, &seeds));
    assert_eq!(
        glyphs.strands.lines.len(),
        lines,
        "the old seeds' strands replaced the new seeds' own"
    );
}

#[test]
fn strands_of_an_older_fit_voxel_or_comparison_never_show() {
    let mut now = Instant::now();
    let (mut chain, _dir) = nested_pair("chain-stale-strands", Vec3::X, 22.0, now);
    assert!(current_strands(&chain, &View::NESTED).is_some());
    let first = Arc::clone(chain.results().comparisons.unwrap());

    assert!(chain.select_fit(FitKind::Scaled));
    assert!(current_strands(&chain, &View::NESTED).is_none());
    pump(&mut chain, &View::NESTED, now);
    assert!(current_strands(&chain, &View::NESTED).is_none());

    chain.set_voxel(1.5 * chain.current_voxel().unwrap(), now);
    assert!(
        current_strands(&chain, &View::NESTED).is_none(),
        "an older voxel's"
    );
    now += SETTLED;
    let mut shown_old = false;
    for _ in 0..100 {
        pump(&mut chain, &View::NESTED, now);
        if current_strands(&chain, &View::NESTED).is_some() {
            shown_old |= Arc::ptr_eq(chain.results().comparisons.unwrap(), &first);
        }
        if chain.busy().is_empty() {
            break;
        }
    }
    assert!(!shown_old, "the old comparisons' strands showed");
    assert!(current_strands(&chain, &View::NESTED).is_some());
    assert_eq!(nested(&chain).fit, FitKind::Scaled);
}

#[test]
fn smoothing_changes_only_what_is_drawn() {
    let now = Instant::now();
    let (mut chain, _dir) = nested_pair("chain-smoothing", Vec3::X, 22.0, now);
    let keys = [
        LayerKey::Wt,
        LayerKey::Ko,
        LayerKey::Intersection,
        LayerKey::Union,
    ];
    let raw: Vec<Vec<Vec3>> = keys
        .iter()
        .map(|&k| {
            let (mesh, smoothed) = chain.shown_mesh(k, false).unwrap();
            assert!(!smoothed && mesh.normals.len() == mesh.positions.len());
            mesh.positions.to_vec()
        })
        .collect();
    let numbers = Arc::clone(chain.results().comparisons.unwrap());
    let strands = nested(&chain).glyphs.strands.lines.len();
    let smoothing = View {
        smoothing: true,
        ..View::NESTED
    };

    pump(&mut chain, &smoothing, now);
    let busy = chain.busy();
    assert!(busy.contains(&JobKind::SmoothObjects) && busy.contains(&JobKind::SmoothNested));
    settle(&mut chain, &smoothing, now);
    for (k, raw) in keys.iter().zip(&raw) {
        let (mesh, smoothed) = chain.shown_mesh(*k, true).unwrap();
        assert!(smoothed, "{k:?} smoothed");
        assert_eq!(mesh.positions.len(), raw.len(), "{k:?}: the same vertices");
        assert_eq!(mesh.normals.len(), raw.len());
        assert!(mesh.positions != raw.as_slice(), "{k:?} moved");
    }
    assert!(
        Arc::ptr_eq(chain.results().comparisons.unwrap(), &numbers),
        "the numbers"
    );
    assert_eq!(nested(&chain).glyphs.strands.lines.len(), strands);

    let only_crosses = |chain: &Chain| chain.busy().iter().all(|&k| k == JobKind::Crosses);
    pump(&mut chain, &View::NESTED, now);
    assert!(only_crosses(&chain), "{:?}", chain.busy());
    settle(&mut chain, &View::NESTED, now);
    for (k, raw) in keys.iter().zip(&raw) {
        let (mesh, smoothed) = chain.shown_mesh(*k, false).unwrap();
        assert!(!smoothed && mesh.positions == raw.as_slice(), "{k:?} raw");
    }
    pump(&mut chain, &smoothing, now);
    assert!(only_crosses(&chain), "smoothed once: {:?}", chain.busy());
    settle(&mut chain, &smoothing, now);
    assert!(chain.shown_mesh(LayerKey::Union, true).unwrap().1);
}

#[test]
fn a_failed_smoothing_is_not_tried_again_until_the_surfaces_change() {
    let now = Instant::now();
    let (mut chain, _dir) = nested_pair("chain-smoothing-failed", Vec3::X, 22.0, now);
    let smoothing = View {
        smoothing: true,
        ..View::NESTED
    };
    chain.panic_next(JobKind::SmoothNested);
    settle(&mut chain, &smoothing, now);
    for _ in 0..3 {
        pump(&mut chain, &smoothing, now);
        assert!(chain.busy().is_empty(), "not tried again");
    }
    assert!(
        !chain.shown_mesh(LayerKey::Union, true).unwrap().1,
        "drawn raw"
    );
    assert!(
        chain.shown_mesh(LayerKey::Wt, true).unwrap().1,
        "the objects smoothed"
    );

    assert!(chain.select_fit(FitKind::Scaled));
    settle(&mut chain, &smoothing, now);
    assert_eq!(nested(&chain).fit, FitKind::Scaled);
    assert!(
        chain.shown_mesh(LayerKey::Union, true).unwrap().1,
        "new surfaces are"
    );
}

#[test]
fn curves_over_the_flow_budget_give_straight_strands_and_say_so() {
    let dir = TempDir::new("chain-flow-note");
    let now = Instant::now();
    let mut chain = Chain::stepped();
    chain.set_flow_budget(1);
    chain.open(Role::Wt, write_sphere(&dir, "a.stl", Vec3::ZERO, 20.0));
    chain.open(Role::Ko, write_sphere(&dir, "b.stl", Vec3::X, 22.0));
    settle(&mut chain, &View::OVERLAY, now);
    assert_eq!(chain.flow_note(), None, "nothing built yet");
    settle(&mut chain, &View::NESTED, now);
    let note = chain.flow_note().expect("the note");
    assert!(
        note.starts_with("Curves unavailable: ")
            && note.contains("exceed the flow budget")
            && note.ends_with("; showing straight lines."),
        "{note}"
    );
    let glyphs = current_strands(&chain, &View::NESTED).expect("straight strands");
    let lines = &glyphs.strands.lines;
    assert!(!lines.is_empty());
    assert!(lines.iter().all(|s| !s.curved && s.points.len() == 2));
}

#[test]
fn crosses_follow_their_surfaces_and_sizes_and_wait_while_hidden() {
    let now = Instant::now();
    let (mut chain, _dir) = nested_pair("chain-crosses", Vec3::X, 22.0, now);
    let crosses = |chain: &Chain, view: &View| {
        let demand = view.demand(chain);
        chain.crosses_for(&demand).map(|c| c.crosses.len())
    };
    let first = crosses(&chain, &View::NESTED).expect("crosses");
    assert!(first > 0, "the KO-outside patch has crosses");

    let sparser = View {
        cross_spacing_voxels: 12.0,
        ..View::NESTED
    };
    assert_eq!(crosses(&chain, &sparser), None, "the old spacing's");
    pump(&mut chain, &sparser, now);
    assert_eq!(chain.busy(), [JobKind::Crosses], "no Nested job");
    settle(&mut chain, &sparser, now);
    let fewer = crosses(&chain, &sparser).unwrap();
    assert!(fewer < first, "{fewer} vs {first}");

    let smaller = View {
        cross_size_voxels: 1.2,
        ..sparser
    };
    assert_eq!(crosses(&chain, &smaller), None, "the old size's");
    settle(&mut chain, &smaller, now);
    assert!(crosses(&chain, &smaller).is_some());

    let hidden = View {
        crosses: false,
        cross_spacing_voxels: 18.0,
        ..smaller
    };
    pump(&mut chain, &hidden, now);
    assert!(
        chain.busy().is_empty(),
        "no Crosses job while they are hidden"
    );
    assert!(
        crosses(&chain, &smaller).is_some(),
        "the ones placed are kept"
    );

    assert!(chain.select_fit(FitKind::Scaled));
    assert_eq!(crosses(&chain, &smaller), None, "another fit's surfaces");
    pump(&mut chain, &smaller, now);
    assert_eq!(crosses(&chain, &smaller), None);
    settle(&mut chain, &smaller, now);
    let placed = chain.crosses_for(&smaller.demand(&chain)).unwrap();
    assert!(placed.key.surfaces.is_current(&nested(&chain).surfaces));
}

#[test]
#[ignore = "needs the example STL; run scripts/run-example-tests.sh"]
fn nested_of_the_example_as_wt_and_ko() {
    let path = example_stl().expect("example STL not found");
    let start = Instant::now();
    let mut chain = compared(path.clone(), path, start);
    settle(&mut chain, &View::NESTED, start);
    let results = chain.results();
    assert_eq!(results.compare_error, None);
    assert_eq!(results.nested_error, None);
    let state = nested(&chain);
    let n = &state.surfaces;
    let shared = n
        .union
        .owners()
        .iter()
        .filter(|&&o| o == crate::nested::Owner::Shared)
        .count();
    let fraction = shared as f64 / n.union.owners().len() as f64;
    eprintln!(
        "nested after {:.1?}: {} intersection / {} union vertices, {} glyphs, {fraction:.4} shared",
        start.elapsed(),
        n.intersection.positions.len(),
        n.union.mesh().positions.len(),
        state.glyphs.seeds.len(),
    );
    assert!(!n.intersection.is_empty());
    assert!(
        state.glyphs.seeds.is_empty(),
        "identical surfaces, no glyphs"
    );
    assert!(fraction > 0.95, "shared fraction {fraction}");
}

#[test]
fn stale_results_say_why_and_whether_the_numbers_wait() {
    let dir = TempDir::new("chain-stale");
    let s = write_sphere(&dir, "s.stl", Vec3::ZERO, 20.0);
    let mut now = Instant::now();
    let mut chain = Chain::stepped();
    assert_eq!(chain.stale(), None, "nothing to show");
    chain.open(Role::Wt, s.clone());
    assert_eq!(
        chain.stale(),
        Some(Stale::Running {
            numbers_stale: true
        })
    );
    chain.open(Role::Ko, s);
    settle(&mut chain, &View::OVERLAY, now);
    assert_eq!(chain.stale(), None);

    let nudge = Nudge {
        shift: [2.0, 0.0, 0.0],
        ..Nudge::default()
    };
    chain.set_nudge(FitKind::Rigid, nudge, now);
    assert_eq!(chain.stale(), Some(Stale::Settling));
    assert!(Stale::Settling.numbers());
    now += SETTLED;
    pump(&mut chain, &View::OVERLAY, now);
    assert_eq!(chain.busy(), [JobKind::Compare]);
    assert_eq!(
        chain.stale(),
        Some(Stale::Running {
            numbers_stale: true
        })
    );
    settle(&mut chain, &View::OVERLAY, now);
    assert_eq!(chain.stale(), None);

    pump(&mut chain, &View::NESTED, now);
    assert_eq!(chain.busy(), [JobKind::Nested]);
    let drawing = chain.stale().unwrap();
    assert_eq!(
        drawing,
        Stale::Running {
            numbers_stale: false
        }
    );
    assert!(!drawing.numbers(), "the nested surfaces don't change them");
    settle(&mut chain, &View::NESTED, now);
    assert_eq!(chain.stale(), None);

    let far = Nudge {
        shift: [1e7, 0.0, 0.0],
        ..Nudge::default()
    };
    for kind in FitKind::ALL {
        chain.set_nudge(kind, far, now);
    }
    assert_eq!(chain.stale(), Some(Stale::Settling));
    now += SETTLED;
    settle(&mut chain, &View::NESTED, now);
    let error = chain.results().compare_error.expect("too far for a grid");
    assert_eq!(chain.stale(), Some(Stale::Failed(error)));
    assert!(Stale::Failed(error).numbers());

    let smoothing = View {
        smoothing: true,
        ..View::NESTED
    };
    pump(&mut chain, &smoothing, now);
    assert!(chain.busy().contains(&JobKind::SmoothObjects));
    assert!(chain.busy().iter().all(|k| !k.affects_numbers()));
    assert_eq!(
        chain.stale(),
        Some(Stale::Running {
            numbers_stale: true
        }),
        "the numbers still wait on the failed compare"
    );

    chain.set_nudge(FitKind::Rigid, Nudge::default(), now);
    assert_eq!(chain.stale(), Some(Stale::Settling), "the edit comes first");
}

fn assert_compared_pair(chain: &Chain, after: &str) {
    let results = chain.results();
    let Some(pair) = chain.compared_pair() else {
        assert!(results.comparisons.is_none(), "{after}: comparisons alone");
        return;
    };
    assert!(Arc::ptr_eq(pair.comparisons, results.comparisons.unwrap()));
    assert!(Arc::ptr_eq(pair.wt, chain.object(Role::Wt).unwrap()));
    assert!(Arc::ptr_eq(pair.ko, chain.object(Role::Ko).unwrap()));
    assert_eq!(pair.active, active(chain), "{after}");
    assert!(results.active_fit.is_some(), "{after}: no fit");
    let own = pair.comparisons.fit(pair.active).map(|c| c as *const _);
    assert_eq!(pair.active_comparison().map(|c| c as *const _), own);
}

#[test]
fn the_compared_pair_is_both_objects_with_their_active_fit_and_comparisons() {
    let dir = TempDir::new("chain-compared-pair");
    let now = Instant::now();
    let mut chain = Chain::stepped();
    assert!(chain.compared_pair().is_none(), "no objects");
    chain.open(Role::Wt, write_sphere(&dir, "wt.stl", Vec3::ZERO, 20.0));
    settle(&mut chain, &View::OVERLAY, now);
    assert!(chain.compared_pair().is_none(), "WT alone");
    assert_compared_pair(&chain, "WT alone");

    let (wt, ko) = cubes_apart(&dir);
    chain.open(Role::Wt, wt);
    chain.open(Role::Ko, ko);
    for step in 0..100 {
        pump(&mut chain, &View::OVERLAY, now);
        assert_compared_pair(&chain, &format!("pump {step}"));
        if chain.busy().is_empty() {
            break;
        }
    }
    let pair = chain.compared_pair().expect("compared");
    assert_eq!(pair.active, FitKind::Rigid);
    assert!(pair.active_comparison().is_some());
    assert!(pair.comparisons.fit(FitKind::AsExported).is_none());

    chain.open(Role::Ko, write_sphere(&dir, "ko.stl", Vec3::ZERO, 20.0));
    for step in 0..100 {
        pump(&mut chain, &View::OVERLAY, now);
        assert_compared_pair(&chain, &format!("new KO pump {step}"));
        if chain.busy().is_empty() {
            break;
        }
    }
    assert!(chain.compared_pair().is_some(), "the new KO compared");

    let mut chain = pair_with_two_region_wt(&dir, now);
    assert_compared_pair(&chain, "a region chosen");
    assert!(chain.compared_pair().is_some());
    chain.change_region(Role::Wt);
    chain.choose_region(Role::Wt, 1);
    assert_pair_hidden(&chain, "choosing another region");
    assert!(chain.compared_pair().is_none(), "the pair is hidden");
    for step in 0..100 {
        pump(&mut chain, &View::OVERLAY, now);
        assert_compared_pair(&chain, &format!("region pump {step}"));
        if chain.busy().is_empty() {
            break;
        }
    }
    assert!(chain.compared_pair().is_some());
}
