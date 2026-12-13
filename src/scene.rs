use serde_json::Value;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct PleiadScene {
    pub atlas: String,
    pub node_ids: Vec<i64>,
    pub sample_dirs: Vec<String>,
}

impl PleiadScene {
    pub fn summary(&self) -> String {
        let mut s = format!("atlas {}", self.atlas);
        if !self.node_ids.is_empty() {
            let ids: Vec<String> = self.node_ids.iter().map(i64::to_string).collect();
            s.push_str(", nodes ");
            s.push_str(&ids.join(", "));
        }
        if !self.sample_dirs.is_empty() {
            s.push_str(", sample ");
            s.push_str(&self.sample_dirs.join("; "));
        }
        s
    }
}

pub fn parse_scene(text: &str) -> Option<PleiadScene> {
    let v: Value = serde_json::from_str(text).ok()?;
    if !v
        .get("schema")?
        .as_str()?
        .starts_with("pleiad.anatomy3d.scene")
    {
        return None;
    }
    let atlas = v.get("atlas_identity")?.as_str()?.to_string();
    let node_ids = v
        .get("node_ids")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default();
    let sample_dirs = v
        .get("sample_dirs")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|d| d.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Some(PleiadScene {
        atlas,
        node_ids,
        sample_dirs,
    })
}

pub fn find_scene(obj_path: &Path) -> Option<PleiadScene> {
    find_scene_reporting(obj_path, |msg| log::debug!("{msg}"))
}

fn find_scene_reporting(obj_path: &Path, mut skipped: impl FnMut(String)) -> Option<PleiadScene> {
    let dir = obj_path.parent()?;
    let stem = obj_path.file_stem()?.to_string_lossy();
    for name in [
        "scene.json".to_string(),
        format!("{stem}.json"),
        format!("{stem}.scene.json"),
    ] {
        let path = dir.join(&name);
        match std::fs::read_to_string(&path) {
            Ok(text) => match parse_scene(&text) {
                Some(scene) => return Some(scene),
                None => skipped(format!(
                    "skipping scene candidate {}: not a Pleiad scene",
                    path.display()
                )),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => skipped(format!(
                "skipping scene candidate {}: cannot read it: {e}",
                path.display()
            )),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("phenomesh-scene-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    const GOOD: &str = r#"{"schema":"pleiad.anatomy3d.scene/v1","atlas_identity":"perens_lsfm_mouse_20um:1.2","node_ids":[1009,8,997],"sample_dirs":["/lab/data/cohort_a/WT/1_AutoF_Topro_NeurF_0point8"],"cmap":null}"#;

    #[test]
    fn pleiad_scene_is_parsed_and_summarised() {
        let s = parse_scene(GOOD).unwrap();
        assert_eq!(s.node_ids, vec![1009, 8, 997]);
        assert_eq!(
            s.summary(),
            "atlas perens_lsfm_mouse_20um:1.2, nodes 1009, 8, 997, sample /lab/data/cohort_a/WT/1_AutoF_Topro_NeurF_0point8"
        );
    }

    #[test]
    fn missing_lists_become_empty_and_samples_are_joined() {
        let s =
            parse_scene(r#"{"schema":"pleiad.anatomy3d.scene/v2","atlas_identity":"a"}"#).unwrap();
        assert!(s.node_ids.is_empty() && s.sample_dirs.is_empty());
        assert_eq!(s.summary(), "atlas a");
        let s = parse_scene(
            r#"{"schema":"pleiad.anatomy3d.scene/v1","atlas_identity":"a","node_ids":[1],"sample_dirs":["/x","/y"]}"#,
        )
        .unwrap();
        assert_eq!(s.summary(), "atlas a, nodes 1, sample /x; /y");
    }

    #[test]
    fn foreign_or_broken_scenes_are_ignored() {
        for t in [
            "",
            "{",
            "[]",
            r#"{"schema":"other/v1","atlas_identity":"a"}"#,
            r#"{"schema":"pleiad.anatomy3d.scene/v1"}"#,
            r#"{"schema":5,"atlas_identity":"a"}"#,
        ] {
            assert!(parse_scene(t).is_none(), "{t:?}");
        }
    }

    #[test]
    fn find_scene_looks_beside_the_obj() {
        let d = temp("find");
        let obj = d.join("x.obj");
        fs::write(&obj, "").unwrap();
        assert!(find_scene(&obj).is_none());
        fs::write(d.join("x.scene.json"), GOOD).unwrap();
        assert!(find_scene(&obj).is_some());
        fs::write(d.join("scene.json"), "garbage").unwrap();
        assert!(find_scene(&obj).is_some());
        fs::remove_file(d.join("x.scene.json")).unwrap();
        assert!(find_scene(&obj).is_none());
        fs::write(d.join("scene.json"), GOOD).unwrap();
        assert_eq!(find_scene(&obj), parse_scene(GOOD));
        fs::remove_file(d.join("scene.json")).unwrap();
        fs::write(d.join("x.json"), GOOD).unwrap();
        assert!(find_scene(&obj).is_some());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn skipped_candidates_are_reported_but_missing_ones_are_not() {
        let d = temp("skipped");
        let obj = d.join("x.obj");
        fs::write(&obj, "").unwrap();
        let mut seen = Vec::new();
        assert!(find_scene_reporting(&obj, |m| seen.push(m)).is_none());
        assert!(seen.is_empty(), "nothing exists: {seen:?}");

        fs::write(d.join("scene.json"), "garbage").unwrap();
        fs::create_dir(d.join("x.json")).unwrap();
        fs::write(d.join("x.scene.json"), GOOD).unwrap();
        let mut seen = Vec::new();
        let found = find_scene_reporting(&obj, |m| seen.push(m));
        assert_eq!(found, parse_scene(GOOD));
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert!(seen[0].contains("scene.json") && seen[0].contains("not a Pleiad scene"));
        assert!(seen[1].contains("x.json") && seen[1].contains("cannot read"));
        let _ = fs::remove_dir_all(&d);
    }
}
