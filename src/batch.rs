use crate::align::{align, FitKind};
use crate::compare::{
    compare_fit, prepare_mesh, prepare_region, read_mesh_file, LoadedFile, Prepared,
};
use crate::grid::default_voxel;
pub use crate::groups::Group;
use crate::metrics::csv_field;
use anyhow::bail;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Animal {
    pub label: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Skipped {
    pub label: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scan {
    pub animals: Vec<Animal>,
    pub skipped: Vec<Skipped>,
}

fn is_mesh(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .is_some_and(|e| matches!(e.to_ascii_lowercase().to_str(), Some("stl" | "obj")))
}

fn name_of(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

pub fn scan(dir: &Path) -> std::io::Result<Scan> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    let mut scan = Scan::default();
    for entry in entries {
        let label = name_of(&entry);
        if label.starts_with('.') {
            continue;
        }
        if is_mesh(&entry) {
            scan.animals.push(Animal { label, path: entry });
        } else if entry.is_dir() {
            let mut meshes: Vec<PathBuf> = match std::fs::read_dir(&entry) {
                Ok(read) => read
                    .filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| is_mesh(p))
                    .collect(),
                Err(e) => {
                    scan.skipped.push(Skipped {
                        label,
                        reason: format!("could not be read: {e}"),
                    });
                    continue;
                }
            };
            match meshes.len() {
                1 => scan.animals.push(Animal {
                    label,
                    path: meshes.remove(0),
                }),
                0 => scan.skipped.push(Skipped {
                    label,
                    reason: "no STL or OBJ file directly inside".into(),
                }),
                n => scan.skipped.push(Skipped {
                    label,
                    reason: format!("{n} mesh files; one animal per folder"),
                }),
            }
        }
    }
    scan.animals.sort_by(|a, b| a.label.cmp(&b.label));
    Ok(scan)
}

pub fn prepare_animal(path: &Path) -> anyhow::Result<Prepared> {
    match read_mesh_file(path)? {
        LoadedFile::Stl(mesh) => prepare_mesh(path.to_path_buf(), mesh),
        LoadedFile::Obj { regions, .. } if regions.len() > 1 => {
            bail!(
                "{} regions; open it on its own to choose one",
                regions.len()
            )
        }
        LoadedFile::Obj { regions, scene } => match regions.into_iter().next() {
            Some(r) => prepare_region(path.to_path_buf(), Some(r.name), scene, r.mesh),
            None => bail!("no faces"),
        },
    }
}

pub fn folder_voxel(prepared: &[Option<Prepared>]) -> Option<f32> {
    prepared
        .iter()
        .flatten()
        .map(|p| default_voxel(p.mean_wall_thickness))
        .filter(|v| v.is_finite() && *v > 0.0)
        .min_by(f32::total_cmp)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PairNumbers {
    pub assd: f64,
    pub rms: f64,
    pub hausdorff: f64,
    pub hd95: f64,
    pub mean_signed_s1_to_s2: f64,
    pub volume_ratio_s2_s1: f64,
    pub dice: f64,
    pub jaccard: f64,
    pub icp_rms: Option<f64>,
    pub voxel: f32,
}

pub fn compare_pair(
    first: &Prepared,
    second: &Prepared,
    voxel: f32,
) -> anyhow::Result<PairNumbers> {
    let fit = align(
        &first.mesh,
        &first.index,
        &second.mesh,
        &second.index,
        FitKind::Rigid,
    );
    let c = compare_fit(first, second, &fit.pose, voxel)?;
    Ok(PairNumbers {
        assd: c.stats.assd,
        rms: c.stats.rms,
        hausdorff: c.stats.hausdorff,
        hd95: c.stats.hd95,
        mean_signed_s1_to_s2: c.stats.mean_signed_wt_to_ko,
        volume_ratio_s2_s1: c.volume_ratio,
        dice: c.dice,
        jaccard: c.jaccard,
        icp_rms: fit.icp_rms,
        voxel,
    })
}

pub fn pairs(n: usize) -> Vec<(usize, usize)> {
    (0..n)
        .flat_map(|i| (i + 1..n).map(move |j| (i, j)))
        .collect()
}

pub fn oriented(groups: &[Option<Group>], i: usize, j: usize) -> (usize, usize) {
    match (groups[i], groups[j]) {
        (Some(Group::Two), Some(Group::One)) => (j, i),
        _ => (i, j),
    }
}

pub enum PairOutcome<'a> {
    Numbers(&'a PairNumbers),
    Failed(&'a str),
    NotCompared,
}

pub struct CsvRow<'a> {
    pub first: usize,
    pub second: usize,
    pub outcome: PairOutcome<'a>,
}

pub const COLUMNS: [&str; 11] = [
    "assd",
    "rms_surface_distance",
    "hausdorff",
    "hausdorff_95",
    "mean_signed_distance_s1_to_s2",
    "volume_ratio_s2_s1",
    "dice",
    "jaccard",
    "icp_rms",
    "voxel",
    "error",
];

pub struct CsvHeader<'a> {
    pub dir: &'a Path,
    pub units: &'a str,
    pub date: &'a str,
    pub group_names: [&'a str; 2],
    pub notes: &'a [String],
}

pub fn to_csv(
    header: &CsvHeader<'_>,
    animals: &[Animal],
    groups: &[Option<Group>],
    rows: &[CsvRow<'_>],
) -> String {
    let one_line = |s: &str| s.replace(['\r', '\n'], " ");
    let mut out = format!(
        "# phenomesh {}\n# date: {}\n# folder: {}\n\
         # every pair of animals under the Rigid fit; s2 is aligned onto s1\n\
         # across groups s1 is the {} animal; within a group, or ungrouped, the first by name\n\
         # dice and jaccard on one voxel for every pair: the finest animal default (mean wall thickness / 8)\n\
         # units: {}\n",
        env!("CARGO_PKG_VERSION"),
        one_line(header.date),
        one_line(&header.dir.display().to_string()),
        one_line(header.group_names[0]),
        one_line(header.units),
    );
    for note in header.notes {
        out.push_str(&format!("# {}\n", one_line(note)));
    }
    out.push_str("s1,s2,s1_group,s2_group,s1_file,s2_file,");
    out.push_str(&COLUMNS.join(","));
    out.push('\n');
    let group_name = |i: usize| {
        groups
            .get(i)
            .copied()
            .flatten()
            .map_or("", |g| header.group_names[g.index()])
    };
    for r in rows {
        let (a, b) = (&animals[r.first], &animals[r.second]);
        let mut cells: Vec<String> = [
            a.label.as_str(),
            b.label.as_str(),
            group_name(r.first),
            group_name(r.second),
        ]
        .iter()
        .map(|t| csv_field(&one_line(t)).into_owned())
        .collect();
        cells.push(csv_field(&a.path.display().to_string()).into_owned());
        cells.push(csv_field(&b.path.display().to_string()).into_owned());
        let failed = |cells: &mut Vec<String>, why: &str| {
            cells.extend(std::iter::repeat_n(String::new(), COLUMNS.len() - 1));
            cells.push(csv_field(&one_line(why)).into_owned());
        };
        match r.outcome {
            PairOutcome::Numbers(n) => {
                let cell = |v: f64| {
                    if v.is_finite() {
                        v.to_string()
                    } else {
                        String::new()
                    }
                };
                cells.extend(
                    [
                        n.assd,
                        n.rms,
                        n.hausdorff,
                        n.hd95,
                        n.mean_signed_s1_to_s2,
                        n.volume_ratio_s2_s1,
                        n.dice,
                        n.jaccard,
                    ]
                    .map(cell),
                );
                cells.push(n.icp_rms.map_or_else(String::new, cell));
                cells.push(n.voxel.to_string());
                cells.push(String::new());
            }
            PairOutcome::Failed(why) => failed(&mut cells, why),
            PairOutcome::NotCompared => failed(&mut cells, "not compared"),
        }
        out.push_str(&cells.join(","));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{cube, uv_sphere, TempDir};

    #[test]
    fn a_folder_gives_one_animal_per_subfolder_and_says_why_others_are_left_out() {
        let dir = TempDir::new("batch-scan");
        for (folder, files) in [
            ("WT_1", &["animal.obj", "scene.json"][..]),
            ("KO_5", &["animal.obj"]),
            ("two", &["a.stl", "b.STL"]),
            ("empty", &[]),
            ("regions", &["notes.txt"]),
        ] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
            for f in files {
                std::fs::write(dir.join(folder).join(f), "").unwrap();
            }
        }
        std::fs::write(dir.join("loose.stl"), "").unwrap();
        std::fs::write(dir.join("readme.md"), "").unwrap();
        let scan = scan(&dir).unwrap();
        let labels: Vec<&str> = scan.animals.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(labels, ["KO_5", "WT_1", "loose.stl"]);
        assert_eq!(scan.animals[1].path, dir.join("WT_1").join("animal.obj"));
        let skipped: Vec<(&str, &str)> = scan
            .skipped
            .iter()
            .map(|s| (s.label.as_str(), s.reason.as_str()))
            .collect();
        assert_eq!(
            skipped,
            [
                ("empty", "no STL or OBJ file directly inside"),
                ("regions", "no STL or OBJ file directly inside"),
                ("two", "2 mesh files; one animal per folder"),
            ]
        );
    }

    #[test]
    fn every_pair_comes_once_with_the_earlier_animal_first() {
        assert_eq!(pairs(3), [(0, 1), (0, 2), (1, 2)]);
        assert_eq!(pairs(8).len(), 28);
        assert!(pairs(1).is_empty());
    }

    #[test]
    fn a_pair_that_cannot_be_compared_says_why_once() {
        let a = prepare_mesh(PathBuf::from("a"), cube(glam::Vec3::ZERO, 40.0)).unwrap();
        let grid = format!("{:#}", compare_pair(&a, &a, 1e-4).err().unwrap());
        assert!(grid.starts_with("Grid would have "), "{grid}");
        assert!(
            grid.contains(" cells; use a voxel size of at least "),
            "{grid}"
        );
        assert_eq!(grid.matches("cells").count(), 1, "{grid}");

        let no_points = Prepared {
            mesh: crate::mesh::Mesh::default(),
            ..prepare_mesh(PathBuf::from("b"), cube(glam::Vec3::ZERO, 20.0)).unwrap()
        };
        assert_eq!(
            format!("{:#}", compare_pair(&a, &no_points, 1.0).err().unwrap()),
            "indexing the aligned second surface: cannot index an empty mesh"
        );
    }

    #[test]
    fn a_pair_compares_as_the_app_does_and_the_csv_has_a_row_per_pair() {
        let dir = TempDir::new("batch-pair");
        let write = |name: &str, r: f32| {
            let path = dir.join(name);
            crate::stl::write_stl_binary(&path, &uv_sphere(glam::Vec3::ZERO, r, 24, 48)).unwrap();
            path
        };
        let prepared = [
            Some(prepare_animal(&write("a.stl", 20.0)).unwrap()),
            None,
            Some(prepare_animal(&write("b.stl", 22.0)).unwrap()),
        ];
        let voxel = folder_voxel(&prepared).unwrap();
        let (a, b) = (prepared[0].as_ref().unwrap(), prepared[2].as_ref().unwrap());
        assert_eq!(
            voxel,
            default_voxel(a.mean_wall_thickness).min(default_voxel(b.mean_wall_thickness)),
            "the finest default"
        );
        let n = compare_pair(a, b, voxel).unwrap();
        assert!(
            (n.volume_ratio_s2_s1 - (22.0_f64 / 20.0).powi(3)).abs() < 0.05,
            "{n:?}"
        );
        assert!(n.assd > 1.0 && n.assd < 3.0, "{n:?}");
        assert!(n.dice > 0.7 && n.dice < 1.0);
        assert_eq!(n.voxel, voxel);

        let animals = [
            Animal {
                label: "WT, one".into(),
                path: dir.join("a.stl"),
            },
            Animal {
                label: "KO".into(),
                path: dir.join("b.stl"),
            },
            Animal {
                label: "C".into(),
                path: dir.join("c.stl"),
            },
        ];
        let groups = [Some(Group::Two), Some(Group::One), None];
        assert_eq!(
            oriented(&groups, 0, 1),
            (1, 0),
            "group 1 first across groups"
        );
        assert_eq!(
            oriented(&groups, 0, 2),
            (0, 2),
            "name order with an ungrouped animal"
        );
        let rows = [
            CsvRow {
                first: 0,
                second: 1,
                outcome: PairOutcome::Numbers(&n),
            },
            CsvRow {
                first: 1,
                second: 0,
                outcome: PairOutcome::Failed("grid too large"),
            },
            CsvRow {
                first: 0,
                second: 2,
                outcome: PairOutcome::NotCompared,
            },
        ];
        let notes = ["group test: none".to_string()];
        let header = CsvHeader {
            dir: &dir,
            units: "µm",
            date: "2026-12-10T12:00:00Z",
            group_names: ["WT", "KO"],
            notes: &notes,
        };
        let csv = to_csv(&header, &animals, &groups, &rows);
        let lines: Vec<&str> = csv.lines().collect();
        assert!(lines[0].starts_with("# phenomesh "));
        assert!(lines.contains(&"# group test: none"));
        let header = lines.iter().position(|l| l.starts_with("s1,s2,")).unwrap();
        let width = lines[header].split(',').count();
        assert_eq!(width, 6 + COLUMNS.len());
        assert!(lines[header + 1].starts_with("\"WT, one\",KO,KO,WT,"));
        assert!(lines[header + 2].ends_with(",grid too large"));
        assert!(lines[header + 3].starts_with("\"WT, one\",C,KO,,"));
        assert!(lines[header + 3].ends_with(",not compared"));
        assert_eq!(lines.len(), header + 4);
    }
}
