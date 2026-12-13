use super::names::SurfaceNames;
use super::{file_name, warning_label, CompareApp, PerRole, Role};
use std::path::{Path, PathBuf};

impl CompareApp {
    fn slot_taken(&self, role: Role) -> bool {
        self.chain.object(role).is_some() || self.chain.opening_file(role).is_some()
    }

    fn drop_plan(&self, paths: &[PathBuf]) -> DropPlan {
        plan_drop(
            paths,
            PerRole([Role::Wt, Role::Ko].map(|r| self.slot_taken(r))),
        )
    }

    pub(super) fn drop_hint(&self, ctx: &egui::Context) {
        let hovered: Vec<Option<PathBuf>> = ctx.input(|i| {
            let files = i.raw.hovered_files.iter();
            files.map(|f| f.path.clone()).collect()
        });
        if hovered.is_empty() {
            return;
        }
        let shade = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("drop_shade"));
        ctx.layer_painter(shade)
            .rect_filled(ctx.content_rect(), 0.0, DROP_SHADE);
        let paths: Vec<PathBuf> = hovered.into_iter().flatten().collect();
        let plan = (!paths.is_empty()).then(|| self.drop_plan(&paths));
        egui::Area::new(egui::Id::new("drop_hint"))
            .order(egui::Order::Tooltip)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .interactable(false)
            .fade_in(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .inner_margin(egui::Margin::same(16))
                    .show(ui, |ui| {
                        ui.set_max_width(DROP_HINT_WIDTH);
                        ui.heading("Drop to open");
                        ui.add_space(4.0);
                        match &plan {
                            Some(DropPlan::Open { files, left_out }) => {
                                for role in [Role::Wt, Role::Ko] {
                                    let Some(path) = &files[role] else {
                                        continue;
                                    };
                                    let reference = match role {
                                        Role::Wt => " (the reference)",
                                        Role::Ko => "",
                                    };
                                    let mut line = format!(
                                        "{}{reference}: {}",
                                        self.names.of(role),
                                        file_name(path)
                                    );
                                    if let Some(old) = self.chain.object(role) {
                                        line.push_str(&format!(
                                            ", replacing {}",
                                            file_name(&old.path)
                                        ));
                                    }
                                    ui.label(line);
                                }
                                if *left_out > 0 {
                                    ui.label(DROP_LEFT_OUT);
                                }
                            }
                            Some(DropPlan::Folder(dir)) => {
                                ui.label(format!(
                                    "Compare every pair of animals in {}",
                                    file_name(dir)
                                ));
                            }
                            Some(refused) => {
                                let problem = refused.problem().unwrap_or_default();
                                warning_label(ui, format!("{problem}."));
                            }
                            None => {}
                        }
                        ui.add_space(8.0);
                        ui.weak(drop_rule(&self.names));
                    });
            });
    }

    pub(super) fn open_dropped(&mut self, ctx: &egui::Context) {
        let paths: Vec<PathBuf> = ctx.input(|i| {
            let files = i.raw.dropped_files.iter();
            files.filter_map(|f| f.path.clone()).collect()
        });
        if paths.is_empty() {
            return;
        }
        match self.drop_plan(&paths) {
            DropPlan::Open { files, .. } => {
                if let [Some(wt), Some(ko)] = &files.0 {
                    self.dropped_pair = Some([wt.clone(), ko.clone()]);
                }
                for role in [Role::Wt, Role::Ko] {
                    if let Some(path) = files[role].clone() {
                        self.open(role, path);
                    }
                }
            }
            DropPlan::Folder(dir) => self.compare_folder(dir, ctx),
            plan => {
                let problem = plan.problem().unwrap_or_default();
                self.drop_note = Some(format!("nothing was opened. {problem}."));
            }
        }
    }
}

#[derive(Debug, PartialEq)]
enum DropPlan {
    Open {
        files: PerRole<Option<PathBuf>>,
        left_out: usize,
    },
    NoMesh,
    TooMany(usize),
    Folder(PathBuf),
}

impl DropPlan {
    fn problem(&self) -> Option<String> {
        match self {
            DropPlan::Open { .. } | DropPlan::Folder(_) => None,
            DropPlan::NoMesh => Some("Phenomesh opens .stl and .obj files".to_string()),
            DropPlan::TooMany(n) => Some(format!("{n} meshes is more than two")),
        }
    }
}

pub(super) fn drop_rule(names: &SurfaceNames) -> String {
    names.fill(
        "One file opens as {1}, or as {2} once {1} has a file. Of two files, the first in \
         alphabetical order is {1}; Swap 1 and 2 trades them after. A folder compares every pair \
         of animals in it.",
    )
}

pub(super) const DROP_LEFT_OUT: &str =
    "Other files are left out; a Pleiad scene.json is read from its OBJ's folder.";

const DROP_HINT_WIDTH: f32 = 420.0;

const DROP_SHADE: egui::Color32 = egui::Color32::from_black_alpha(170);

fn plan_drop(paths: &[PathBuf], taken: PerRole<bool>) -> DropPlan {
    if let [one] = paths {
        if one.is_dir() {
            return DropPlan::Folder(one.clone());
        }
    }
    let (meshes, others): (Vec<&PathBuf>, Vec<&PathBuf>) =
        paths.iter().partition(|p| is_mesh_file(p));
    let mut files = PerRole::<Option<PathBuf>>::default();
    match meshes[..] {
        [] => return DropPlan::NoMesh,
        [one] => {
            let free = if taken[Role::Wt] { Role::Ko } else { Role::Wt };
            files[free] = Some(one.clone());
        }
        [a, b] => {
            let (first, second) = if sort_key(a) <= sort_key(b) {
                (a, b)
            } else {
                (b, a)
            };
            files[Role::Wt] = Some(first.clone());
            files[Role::Ko] = Some(second.clone());
        }
        ref more => return DropPlan::TooMany(more.len()),
    }
    DropPlan::Open {
        files,
        left_out: others.len(),
    }
}

fn is_mesh_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("stl") || e.eq_ignore_ascii_case("obj"))
}

fn sort_key(path: &Path) -> (String, String) {
    let lower = |s: &std::ffi::OsStr| s.to_string_lossy().to_lowercase();
    (
        path.file_name().map_or_else(String::new, lower),
        lower(path.as_os_str()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_files_go_where_the_rule_says() {
        let p = |name: &str| PathBuf::from(format!("/data/{name}"));
        let open = |paths: &[&str], taken: [bool; 2]| {
            let paths: Vec<PathBuf> = paths.iter().map(|n| p(n)).collect();
            match plan_drop(&paths, PerRole(taken)) {
                DropPlan::Open { files, left_out } => {
                    (files.map(|f| f.map(|f| file_name(&f))).0, left_out)
                }
                other => panic!("{paths:?}: {other:?}"),
            }
        };
        let some = |name: &str| Some(name.to_string());
        let nothing = [false, false];
        let wt_open = [true, false];
        let both_open = [true, true];
        assert_eq!(open(&["a.stl"], nothing), ([some("a.stl"), None], 0));
        assert_eq!(open(&["a.stl"], wt_open), ([None, some("a.stl")], 0));
        assert_eq!(open(&["a.stl"], [false, true]), ([some("a.stl"), None], 0));
        assert_eq!(open(&["a.stl"], both_open), ([None, some("a.stl")], 0));
        assert_eq!(
            open(&["b.stl", "A.stl"], nothing),
            ([some("A.stl"), some("b.stl")], 0)
        );
        assert_eq!(
            open(&["cortex_WT.stl", "cortex_KO.stl"], nothing),
            ([some("cortex_KO.stl"), some("cortex_WT.stl")], 0),
            "a WT or KO in a name means nothing"
        );
        let two = |a: &str, b: &str| {
            let paths = [PathBuf::from(a), PathBuf::from(b)];
            match plan_drop(&paths, PerRole(nothing)) {
                DropPlan::Open { files, .. } => files.0.map(Option::unwrap),
                other => panic!("{other:?}"),
            }
        };
        let pleiad = ["/data/WT_2/animal.obj", "/data/KO_7/animal.obj"];
        for (a, b) in [(pleiad[0], pleiad[1]), (pleiad[1], pleiad[0])] {
            assert_eq!(
                two(a, b),
                [PathBuf::from(pleiad[1]), PathBuf::from(pleiad[0])],
                "two animal.obj files go by their folders, whichever is dropped first"
            );
        }
        assert_eq!(
            open(&["animal.obj", "scene.json"], nothing),
            ([some("animal.obj"), None], 1),
            "a Pleiad export dropped with its scene is one mesh"
        );

        let refused = |paths: &[&str]| {
            let paths: Vec<PathBuf> = paths.iter().map(|n| p(n)).collect();
            plan_drop(&paths, PerRole(nothing))
        };
        assert_eq!(refused(&["scene.json", "notes.txt"]), DropPlan::NoMesh);
        assert_eq!(refused(&["a.stl", "b.stl", "c.obj"]), DropPlan::TooMany(3));

        let dir = crate::test_support::TempDir::new("drop-folder");
        let folder = dir.to_path_buf();
        assert_eq!(
            plan_drop(std::slice::from_ref(&folder), PerRole(nothing)),
            DropPlan::Folder(folder.clone()),
            "one folder compares its animals"
        );
        assert_eq!(
            plan_drop(&[folder, p("a.stl")], PerRole(nothing)),
            DropPlan::Open {
                files: PerRole([Some(p("a.stl")), None]),
                left_out: 1
            },
            "a folder among files is left out"
        );
    }
}
