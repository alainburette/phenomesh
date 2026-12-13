use super::palette::{save_settings, Settings};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::thread::JoinHandle;

pub struct FileWriter<T: Send + 'static> {
    tx: Option<Sender<T>>,
    thread: Option<JoinHandle<()>>,
}

pub type SettingsWriter = FileWriter<Settings>;

impl<T: Send + 'static> FileWriter<T> {
    pub fn new(path: PathBuf, write: fn(&Path, &T) -> std::io::Result<()>) -> Self {
        let (tx, rx) = channel::<T>();
        let thread = std::thread::spawn(move || {
            while let Ok(mut value) = rx.recv() {
                while let Ok(newer) = rx.try_recv() {
                    value = newer;
                }
                if let Err(e) = write(&path, &value) {
                    log::warn!("saving {} failed: {e}", path.display());
                }
            }
        });
        FileWriter {
            tx: Some(tx),
            thread: Some(thread),
        }
    }

    pub fn save(&self, value: T) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(value);
        }
    }

    pub fn finish(&mut self) {
        self.tx = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl SettingsWriter {
    pub fn for_settings(path: PathBuf) -> Self {
        FileWriter::new(path, save_settings)
    }
}

impl<T: Send + 'static> Drop for FileWriter<T> {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::Receiver;
    use std::sync::{Arc, Mutex};

    struct Save {
        n: u32,
        written: Arc<Mutex<Vec<u32>>>,
        started: Sender<()>,
        release: Arc<Mutex<Receiver<()>>>,
    }

    fn write(_: &Path, save: &Save) -> std::io::Result<()> {
        save.written.lock().unwrap().push(save.n);
        let _ = save.started.send(());
        let _ = save.release.lock().unwrap().recv();
        Ok(())
    }

    #[test]
    fn a_save_still_waiting_when_a_newer_one_arrives_is_skipped() {
        let written = Arc::new(Mutex::new(Vec::new()));
        let (started_tx, started) = channel();
        let (release, release_rx) = channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let save = |n| Save {
            n,
            written: Arc::clone(&written),
            started: started_tx.clone(),
            release: Arc::clone(&release_rx),
        };
        let mut writer = FileWriter::new(PathBuf::from("unused"), write);
        writer.save(save(1));
        started.recv().unwrap();
        writer.save(save(2));
        writer.save(save(3));
        drop(release);
        writer.finish();
        assert_eq!(
            *written.lock().unwrap(),
            [1, 3],
            "1 was being written; 2 waited behind 3"
        );
    }
}
