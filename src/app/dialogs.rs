use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileFilter {
    pub name: &'static str,
    pub extension: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FileDialogs {
    #[cfg_attr(test, allow(dead_code))]
    Desktop,
    #[cfg(test)]
    Answer(Option<PathBuf>),
}

impl Default for FileDialogs {
    #[cfg(not(test))]
    fn default() -> Self {
        FileDialogs::Desktop
    }

    #[cfg(test)]
    fn default() -> Self {
        FileDialogs::Answer(None)
    }
}

impl FileDialogs {
    pub fn pick_mesh_blocking(&self, title: &str) -> Option<PathBuf> {
        match self {
            FileDialogs::Desktop => rfd::FileDialog::new()
                .set_title(title)
                .add_filter("Meshes (STL, OBJ)", &["stl", "obj", "STL", "OBJ"])
                .pick_file(),
            #[cfg(test)]
            FileDialogs::Answer(path) => path.clone(),
        }
    }

    pub fn pick_folder_blocking(&self, title: &str) -> Option<PathBuf> {
        match self {
            FileDialogs::Desktop => rfd::FileDialog::new().set_title(title).pick_folder(),
            #[cfg(test)]
            FileDialogs::Answer(path) => path.clone(),
        }
    }

    pub fn save_blocking(
        &self,
        title: &str,
        filter: FileFilter,
        name: &str,
        dir: Option<PathBuf>,
    ) -> Option<PathBuf> {
        match self {
            FileDialogs::Desktop => {
                let mut dialog = rfd::FileDialog::new()
                    .set_title(title)
                    .add_filter(filter.name, &[filter.extension])
                    .set_file_name(format!("{name}.{}", filter.extension));
                if let Some(dir) = dir.filter(|d| d.is_dir()) {
                    dialog = dialog.set_directory(dir);
                }
                dialog.save_file()
            }
            #[cfg(test)]
            FileDialogs::Answer(path) => path.clone(),
        }
    }
}
