use std::path::{Path, PathBuf};

const FOLDERS: [&str; 2] = ["WT_2", "KO_7"];

pub const SURFACE_NAMES: [&str; 2] = ["WT", "KO"];

const MESH: &str = "animal.obj";
const SCENE: &str = "scene.json";

const FILES: [(&str, &str, &[u8]); 4] = [
    (
        "WT_2",
        MESH,
        include_bytes!("../../assets/example/WT_2/animal.obj"),
    ),
    (
        "WT_2",
        SCENE,
        include_bytes!("../../assets/example/WT_2/scene.json"),
    ),
    (
        "KO_7",
        MESH,
        include_bytes!("../../assets/example/KO_7/animal.obj"),
    ),
    (
        "KO_7",
        SCENE,
        include_bytes!("../../assets/example/KO_7/scene.json"),
    ),
];

/// An empty or relative `XDG_DATA_HOME` is ignored, as the XDG specification says. On Windows the
/// example goes in `LOCALAPPDATA`.
pub fn default_dir() -> Option<PathBuf> {
    dir_from(
        std::env::var_os("XDG_DATA_HOME"),
        super::palette::windows_var("LOCALAPPDATA"),
        std::env::var_os("HOME"),
    )
}

fn dir_from(
    xdg_data_home: Option<std::ffi::OsString>,
    local_appdata: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let base =
        super::palette::user_folder([xdg_data_home, local_appdata], home, &[".local", "share"])?;
    Some(base.join("phenomesh").join("example"))
}

pub fn unpack(dir: &Path) -> std::io::Result<[PathBuf; 2]> {
    for (animal, name, bytes) in FILES {
        let folder = dir.join(animal);
        let path = folder.join(name);
        if std::fs::read(&path).is_ok_and(|old| old == bytes) {
            continue;
        }
        std::fs::create_dir_all(&folder)?;
        super::palette::write_atomically(&path, bytes)?;
    }
    Ok(FOLDERS.map(|animal| dir.join(animal).join(MESH)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn the_example_unpacks_once_as_a_pleiad_pair_and_repairs_a_changed_file() {
        let dir = TempDir::new("example-unpack");
        let [wt, ko] = unpack(&dir).unwrap();
        assert_eq!(wt, dir.join("WT_2").join("animal.obj"));
        assert_eq!(ko, dir.join("KO_7").join("animal.obj"));
        for path in [&wt, &ko] {
            let scene = crate::scene::find_scene(path).expect("a Pleiad scene beside the mesh");
            assert!(scene.atlas.starts_with("perens_lsfm_mouse"));
            assert!(scene.sample_dirs.is_empty(), "no lab paths in the example");
        }

        std::fs::write(&ko, "damaged").unwrap();
        unpack(&dir).unwrap();
        assert_eq!(std::fs::read(&ko).unwrap(), FILES[2].2);
    }

    #[test]
    fn the_example_folder_follows_xdg_data_home() {
        let os = |s: &str| Some(std::ffi::OsString::from(s));
        assert_eq!(
            dir_from(os("/data"), None, os("/home/u")),
            Some(PathBuf::from("/data/phenomesh/example"))
        );
        assert_eq!(
            dir_from(os("relative"), None, os("/home/u")),
            Some(PathBuf::from("/home/u/.local/share/phenomesh/example"))
        );
        assert_eq!(dir_from(None, None, None), None);
    }

    #[test]
    fn on_windows_the_example_folder_is_in_local_appdata() {
        let os = |s: &str| Some(std::ffi::OsString::from(s));
        assert_eq!(
            dir_from(None, os("/users/u/local"), os("/c/users/u")),
            Some(PathBuf::from("/users/u/local/phenomesh/example"))
        );
        assert_eq!(
            dir_from(None, os("/users/u/local"), None),
            Some(PathBuf::from("/users/u/local/phenomesh/example"))
        );
    }
}
