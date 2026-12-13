use crate::obj::display_name;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const MAX: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
}

impl Opened {
    pub fn new(path: &Path, region: Option<&str>) -> Self {
        Opened {
            path: path.to_path_buf(),
            region: region.map(str::to_string),
        }
    }

    pub fn label(&self) -> String {
        let shown = with_folder(&self.path);
        match &self.region {
            Some(region) => format!("{shown} ({})", display_name(region)),
            None => shown,
        }
    }
}

pub fn with_folder(path: &Path) -> String {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
    let file = name(path).unwrap_or_else(|| path.display().to_string());
    match path.parent().and_then(name) {
        Some(folder) => format!("{folder}/{file}"),
        None => file,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentPair(pub [Opened; 2]);

impl RecentPair {
    pub fn label(&self) -> String {
        format!("{} and {}", self.0[0].label(), self.0[1].label())
    }

    pub fn paths(&self) -> String {
        let line = |o: &Opened| match &o.region {
            Some(region) => format!("{} ({})", o.path.display(), display_name(region)),
            None => o.path.display().to_string(),
        };
        format!("1: {}\n2: {}", line(&self.0[0]), line(&self.0[1]))
    }

    fn same_surfaces(&self, other: &RecentPair) -> bool {
        let [a, b] = &self.0;
        let [c, d] = &other.0;
        (a == c && b == d) || (a == d && b == c)
    }
}

pub fn remember(list: &mut Vec<RecentPair>, pair: RecentPair) {
    list.retain(|p| !p.same_surfaces(&pair));
    list.insert(0, pair);
    list.truncate(MAX);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(a: &str, b: &str) -> RecentPair {
        RecentPair([
            Opened::new(Path::new(a), None),
            Opened::new(Path::new(b), None),
        ])
    }

    #[test]
    fn the_newest_pair_comes_first_once_and_the_list_is_capped() {
        let mut list = Vec::new();
        for i in 0..MAX + 3 {
            remember(&mut list, pair(&format!("/m/{i}/a.obj"), "/m/ref/a.obj"));
        }
        assert_eq!(list.len(), MAX);
        assert_eq!(
            list[0],
            pair(&format!("/m/{}/a.obj", MAX + 2), "/m/ref/a.obj")
        );
        remember(
            &mut list,
            pair("/m/ref/a.obj", &format!("/m/{}/a.obj", MAX + 1)),
        );
        assert_eq!(list.len(), MAX, "the swapped pair replaces its entry");
        assert_eq!(list[0].0[0].path, Path::new("/m/ref/a.obj"));
    }

    #[test]
    fn labels_name_the_folder_since_exports_share_a_file_name() {
        let mut p = pair("/data/mesh/WT_1/animal.obj", "/data/mesh/KO_5/animal.obj");
        assert_eq!(p.label(), "WT_1/animal.obj and KO_5/animal.obj");
        p.0[1].region = Some("CA".into());
        assert!(p.label().ends_with("KO_5/animal.obj (CA)"), "{}", p.label());
        assert!(p.paths().contains("2: /data/mesh/KO_5/animal.obj (CA)"));
    }

    #[test]
    fn pairs_round_trip_through_json_and_leave_out_a_missing_region() {
        let p = pair("/a/x.stl", "/b/y.stl");
        let json = serde_json::to_string(&p).unwrap();
        assert!(!json.contains("region"), "{json}");
        assert_eq!(serde_json::from_str::<RecentPair>(&json).unwrap(), p);
    }
}
