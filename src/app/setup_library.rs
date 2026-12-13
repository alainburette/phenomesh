use super::palette::write_atomically;
use super::persistence::FileWriter;
use super::setups::{
    backup_path, clean_name, load_setups_checked, save_setups, Setup, UnnamedSetup,
};
use shelf::Shelf;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveOutcome {
    Saved,
    AskReplace,
    Refused,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingSetupChange {
    Delete(String),
    Update(String),
    Replace(String),
}

impl PendingSetupChange {
    fn name(&self) -> &str {
        match self {
            PendingSetupChange::Delete(name)
            | PendingSetupChange::Update(name)
            | PendingSetupChange::Replace(name) => name,
        }
    }

    pub fn question(&self) -> String {
        match self {
            PendingSetupChange::Delete(name) => format!("Delete '{name}'?"),
            PendingSetupChange::Update(name) => {
                format!("Overwrite '{name}' with the current state?")
            }
            PendingSetupChange::Replace(name) => format!("'{name}' already exists. Replace it?"),
        }
    }

    pub fn action(&self) -> &'static str {
        match self {
            PendingSetupChange::Delete(_) => "Delete",
            PendingSetupChange::Update(_) => "Overwrite",
            PendingSetupChange::Replace(_) => "Replace",
        }
    }
}

mod shelf {
    use super::{PendingSetupChange, Setup};

    #[derive(Default)]
    pub struct Shelf {
        setups: Vec<Setup>,
        question: Option<PendingSetupChange>,
    }

    impl Shelf {
        pub fn new(setups: Vec<Setup>) -> Self {
            Shelf {
                setups,
                question: None,
            }
        }

        pub fn list(&self) -> &[Setup] {
            &self.setups
        }

        pub fn question(&self) -> Option<&PendingSetupChange> {
            self.question.as_ref()
        }

        pub fn ask(&mut self, question: PendingSetupChange) -> bool {
            let held = self.setups.iter().any(|s| s.name == question.name());
            if held {
                self.question = Some(question);
            }
            held
        }

        pub fn take_question(&mut self) -> Option<PendingSetupChange> {
            self.question.take()
        }

        pub fn drop_question(&mut self) {
            self.question = None;
        }

        pub fn rename(&mut self, from: &str, to: &str) -> bool {
            let Some(setup) = self.setups.iter_mut().find(|s| s.name == from) else {
                return false;
            };
            setup.name = to.to_string();
            self.question = None;
            true
        }

        pub fn remove(&mut self, name: &str) {
            self.setups.retain(|s| s.name != name);
            self.question = None;
        }

        pub fn put(&mut self, setup: Setup) {
            match self.setups.iter_mut().find(|s| s.name == setup.name) {
                Some(old) => *old = setup,
                None => self.setups.push(setup),
            }
        }
    }
}

pub struct SetupsSave {
    setups: Vec<Setup>,
    backup: Option<Arc<Vec<u8>>>,
}

fn write_setups(path: &Path, save: &SetupsSave) -> std::io::Result<()> {
    if let Some(original) = &save.backup {
        let bak = backup_path(path);
        if std::fs::read(&bak).ok().as_deref() != Some(original.as_slice()) {
            write_atomically(&bak, original)?;
        }
    }
    save_setups(path, &save.setups)
}

#[derive(Default)]
pub struct SetupLibrary {
    shelf: Shelf,
    selected: Option<String>,
    new_name: String,
    rename: Option<String>,
    status: Option<String>,
    path: Option<PathBuf>,
    writer: Option<FileWriter<SetupsSave>>,
    original_to_back_up: Option<Arc<Vec<u8>>>,
}

impl SetupLibrary {
    pub fn open(path: Option<PathBuf>) -> Self {
        let mut library = SetupLibrary::default();
        if let Some(path) = &path {
            let loaded = load_setups_checked(path);
            library.shelf = Shelf::new(loaded.setups);
            library.original_to_back_up = loaded.original_to_back_up.map(Arc::new);
        }
        library.path = path;
        library
    }

    pub fn list(&self) -> &[Setup] {
        self.shelf.list()
    }

    pub fn get(&self, name: &str) -> Option<&Setup> {
        self.list().iter().find(|s| s.name == name)
    }

    fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn select(&mut self, name: Option<String>) {
        if self.selected != name {
            self.selected = name.filter(|n| self.contains(n));
            self.rename = None;
            self.shelf.drop_question();
        }
    }

    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    pub fn set_status(&mut self, status: String) {
        self.status = Some(status);
    }

    pub fn confirm(&self) -> Option<&PendingSetupChange> {
        self.shelf.question()
    }

    pub fn new_name_mut(&mut self) -> &mut String {
        &mut self.new_name
    }

    #[cfg(test)]
    pub fn new_name(&self) -> &str {
        &self.new_name
    }

    pub fn start_rename(&mut self) {
        self.rename = self.selected.clone();
    }

    #[cfg(test)]
    pub fn rename_draft(&self) -> Option<&str> {
        self.rename.as_deref()
    }

    pub fn rename_draft_mut(&mut self) -> Option<&mut String> {
        self.selected.as_ref()?;
        self.rename.as_mut()
    }

    pub fn cancel_rename(&mut self) {
        self.rename = None;
    }

    pub fn submit_rename(&mut self) {
        let (Some(from), Some(to)) = (self.selected.clone(), self.rename.clone()) else {
            return;
        };
        match self.rename(&from, &to) {
            Ok(()) => self.rename = None,
            Err(e) => self.status = Some(e),
        }
    }

    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        let to = clean_name(to).ok_or_else(|| "A setup needs a name.".to_string())?;
        if to != from && self.contains(&to) {
            return Err(format!("'{to}' already exists."));
        }
        if !self.shelf.rename(from, &to) {
            return Err(format!("'{from}' is gone."));
        }
        if self.selected.as_deref() == Some(from) {
            self.selected = Some(to.clone());
        }
        self.queue_write();
        self.status = Some(format!("Renamed '{from}' to '{to}'."));
        Ok(())
    }

    pub fn save_as(
        &mut self,
        name: &str,
        current: Result<UnnamedSetup, &'static str>,
    ) -> SaveOutcome {
        let Some(name) = clean_name(name) else {
            self.status = Some("A setup needs a name.".to_string());
            return SaveOutcome::Refused;
        };
        if let Err(why) = &current {
            self.status = Some(format!("Not saved: {why}."));
            return SaveOutcome::Refused;
        }
        if self.shelf.ask(PendingSetupChange::Replace(name.clone())) {
            return SaveOutcome::AskReplace;
        }
        if self.store(&name, current) {
            SaveOutcome::Saved
        } else {
            SaveOutcome::Refused
        }
    }

    pub fn save_new(&mut self, current: Result<UnnamedSetup, &'static str>) -> SaveOutcome {
        let name = self.new_name.clone();
        let outcome = self.save_as(&name, current);
        if outcome == SaveOutcome::Saved {
            self.new_name.clear();
        }
        outcome
    }

    pub fn request_update(&mut self, name: &str, blocked: Option<&'static str>) {
        if let Some(why) = blocked {
            self.status = Some(format!("Not updated: {why}."));
        } else {
            self.shelf.ask(PendingSetupChange::Update(name.to_string()));
        }
    }

    pub fn request_delete(&mut self, name: &str) {
        self.shelf.ask(PendingSetupChange::Delete(name.to_string()));
    }

    pub fn answer(&mut self, yes: bool, current: Result<UnnamedSetup, &'static str>) {
        let Some(confirm) = self.shelf.take_question() else {
            return;
        };
        if !yes {
            return;
        }
        match confirm {
            PendingSetupChange::Delete(name) => {
                self.shelf.remove(&name);
                if self.selected.as_deref() == Some(name.as_str()) {
                    self.selected = None;
                    self.rename = None;
                }
                self.queue_write();
                self.status = Some(format!("Deleted '{name}'."));
            }
            PendingSetupChange::Update(name) => {
                self.store(&name, current);
            }
            PendingSetupChange::Replace(name) => {
                self.new_name.clear();
                self.store(&name, current);
            }
        }
    }

    fn store(&mut self, name: &str, current: Result<UnnamedSetup, &'static str>) -> bool {
        let setup = match current {
            Ok(setup) => setup.named(name),
            Err(why) => {
                self.status = Some(format!("Not saved: {why}."));
                return false;
            }
        };
        self.status = Some(format!("Saved '{name}'."));
        self.shelf.put(setup);
        self.selected = Some(name.to_string());
        self.queue_write();
        true
    }

    #[cfg(test)]
    pub fn put(&mut self, setup: Setup) {
        self.shelf.put(setup);
    }

    fn queue_write(&mut self) {
        let Some(path) = &self.path else {
            return;
        };
        let writer = self
            .writer
            .get_or_insert_with(|| FileWriter::new(path.clone(), write_setups));
        writer.save(SetupsSave {
            setups: self.shelf.list().to_vec(),
            backup: self.original_to_back_up.clone(),
        });
    }

    pub fn flush(&mut self) {
        if let Some(writer) = self.writer.as_mut() {
            writer.finish();
        }
        self.writer = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::palette::Rgb;
    use crate::app::setups::load_setups;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "phenomesh-setup-library-test-{}-{}",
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

    fn state(wt: u8) -> Result<UnnamedSetup, &'static str> {
        Ok(UnnamedSetup::of(Setup {
            wt: Some(Rgb([wt; 3])),
            ..Setup::default()
        }))
    }

    fn names(library: &SetupLibrary) -> Vec<String> {
        library.list().iter().map(|s| s.name.clone()).collect()
    }

    fn held(library: &SetupLibrary, name: &str) -> Setup {
        library.get(name).cloned().unwrap()
    }

    #[test]
    fn rename_delete_and_duplicate_names() {
        let mut lib = SetupLibrary::default();
        assert_eq!(lib.save_as("  ", state(0)), SaveOutcome::Refused, "no name");
        assert!(lib.list().is_empty());
        assert_eq!(
            lib.save_as(" Striatum figure ", state(0)),
            SaveOutcome::Saved
        );
        assert_eq!(lib.save_as("Cortex", state(0)), SaveOutcome::Saved);
        assert_eq!(lib.list()[0].name, "Striatum figure", "trimmed");
        assert_eq!(lib.selected(), Some("Cortex"));

        assert!(lib.rename("Cortex", "Hippocampus").is_ok());
        assert_eq!(lib.selected(), Some("Hippocampus"));
        assert!(lib.rename("Hippocampus", "Striatum figure").is_err());
        assert!(lib.rename("Hippocampus", " ").is_err());
        assert_eq!(names(&lib), ["Striatum figure", "Hippocampus"]);

        assert_eq!(
            lib.save_as("Striatum figure", state(1)),
            SaveOutcome::AskReplace
        );
        assert_eq!(
            lib.confirm(),
            Some(&PendingSetupChange::Replace("Striatum figure".into()))
        );
        assert_ne!(held(&lib, "Striatum figure").wt, Some(Rgb([1, 1, 1])));
        lib.answer(false, state(1));
        assert!(lib.confirm().is_none());
        assert_ne!(
            held(&lib, "Striatum figure").wt,
            Some(Rgb([1, 1, 1])),
            "kept"
        );
        assert_eq!(
            lib.save_as("Striatum figure", state(1)),
            SaveOutcome::AskReplace
        );
        lib.answer(true, state(1));
        assert_eq!(
            held(&lib, "Striatum figure").wt,
            Some(Rgb([1, 1, 1])),
            "replaced"
        );
        assert_eq!(lib.list().len(), 2);

        lib.request_update("Hippocampus", None);
        assert_eq!(
            lib.confirm(),
            Some(&PendingSetupChange::Update("Hippocampus".into()))
        );
        assert_eq!(
            lib.confirm().unwrap().question(),
            "Overwrite 'Hippocampus' with the current state?"
        );
        lib.answer(true, state(2));
        assert_eq!(held(&lib, "Hippocampus").wt, Some(Rgb([2, 2, 2])));

        lib.request_delete("Striatum figure");
        assert_eq!(
            lib.confirm().unwrap().question(),
            "Delete 'Striatum figure'?"
        );
        lib.answer(false, state(0));
        assert_eq!(lib.list().len(), 2);
        lib.request_delete("Striatum figure");
        lib.answer(true, state(0));
        assert_eq!(names(&lib), ["Hippocampus"]);
    }

    #[test]
    fn questions_do_not_outlive_their_setup() {
        let mut lib = SetupLibrary::default();
        assert_eq!(lib.save_as("A", state(0)), SaveOutcome::Saved);
        assert_eq!(lib.save_as("B", state(0)), SaveOutcome::Saved);
        lib.request_update("B", None);
        assert!(lib.confirm().is_some());
        lib.select(Some("A".into()));
        assert!(lib.confirm().is_none());
        lib.request_update("A", None);
        lib.rename("A", "C").unwrap();
        assert!(lib.confirm().is_none());
    }

    #[test]
    fn the_selection_always_names_a_setup() {
        let mut lib = SetupLibrary::default();
        let named = |lib: &SetupLibrary, after: &str| {
            if let Some(name) = lib.selected() {
                assert!(lib.get(name).is_some(), "after {after}: '{name}' is listed");
            }
        };
        lib.select(Some("Missing".into()));
        assert_eq!(lib.selected(), None, "a missing name is not picked");
        lib.save_as("A", state(0));
        lib.save_as("B", state(0));
        named(&lib, "saving");
        lib.save_as("A", state(1));
        lib.answer(true, state(1));
        assert_eq!(lib.selected(), Some("A"), "the replaced setup is picked");
        lib.start_rename();
        *lib.rename_draft_mut().unwrap() = "C".into();
        lib.submit_rename();
        assert_eq!(lib.selected(), Some("C"));
        assert_eq!(lib.rename_draft(), None, "the box closes");
        named(&lib, "renaming the picked setup");
        lib.request_delete("C");
        lib.answer(true, state(0));
        assert_eq!(lib.selected(), None);
        assert!(lib.rename_draft_mut().is_none());
        named(&lib, "deleting the picked setup");
        lib.select(Some("B".into()));
        lib.request_delete("B");
        lib.answer(true, state(0));
        assert_eq!(lib.selected(), None);
        assert!(lib.list().is_empty());
        lib.select(Some("B".into()));
        assert_eq!(lib.selected(), None, "a deleted name is not picked");
    }

    #[test]
    fn a_refused_rename_keeps_the_box_open_and_says_why() {
        let mut lib = SetupLibrary::default();
        lib.save_as("A", state(0));
        lib.save_as("B", state(0));
        lib.start_rename();
        assert_eq!(lib.rename_draft(), Some("B"));
        *lib.rename_draft_mut().unwrap() = "A".into();
        lib.submit_rename();
        assert_eq!(lib.status(), Some("'A' already exists."));
        assert_eq!(lib.rename_draft(), Some("A"), "still open");
        lib.cancel_rename();
        assert_eq!(lib.rename_draft(), None);
        assert_eq!(names(&lib), ["A", "B"]);
    }

    #[test]
    fn the_new_name_is_cleared_once_saved_or_replaced() {
        let mut lib = SetupLibrary::default();
        *lib.new_name_mut() = "A".into();
        assert_eq!(lib.save_new(Err("busy")), SaveOutcome::Refused);
        assert_eq!(lib.status(), Some("Not saved: busy."));
        assert_eq!(lib.new_name(), "A", "kept to try again");
        assert_eq!(lib.save_new(state(0)), SaveOutcome::Saved);
        assert_eq!(lib.new_name(), "");
        *lib.new_name_mut() = "A".into();
        assert_eq!(lib.save_new(state(1)), SaveOutcome::AskReplace);
        assert_eq!(lib.new_name(), "A");
        lib.answer(true, Err("busy"));
        assert_eq!(
            lib.new_name(),
            "",
            "cleared even when the replace is refused"
        );
        assert_eq!(held(&lib, "A").wt, Some(Rgb([0, 0, 0])), "not replaced");
        lib.request_update("A", Some("busy"));
        assert!(lib.confirm().is_none(), "Update does not even ask");
        assert_eq!(lib.status(), Some("Not updated: busy."));
    }

    #[test]
    fn a_damaged_setups_file_is_backed_up_before_it_is_rewritten() {
        let dir = TempDir::new();
        let path = dir.0.join("setups.json");
        let bak = backup_path(&path);
        let original = r##"{"setups": [{"name": "Good", "wt": "#112233"},
            {"name": "Half", "wt": "nonsense"}, 17]}"##;
        std::fs::write(&path, original).unwrap();
        let mut lib = SetupLibrary::open(Some(path.clone()));
        assert_eq!(lib.list().len(), 2);
        assert!(!bak.exists(), "nothing is written until the list changes");
        lib.request_delete("Good");
        lib.answer(true, state(0));
        lib.request_delete("Half");
        lib.answer(true, state(0));
        lib.flush();
        assert_eq!(
            std::fs::read(&bak).unwrap(),
            original.as_bytes(),
            "original kept"
        );
        assert!(load_setups(&path).is_empty(), "the list as it is now");

        let clean = dir.0.join("clean.json");
        std::fs::write(&clean, r##"{"setups": [{"name": "A", "wt": "#112233"}]}"##).unwrap();
        let mut lib = SetupLibrary::open(Some(clean.clone()));
        lib.request_delete("A");
        lib.answer(true, state(0));
        lib.flush();
        assert!(!backup_path(&clean).exists());
    }
}
