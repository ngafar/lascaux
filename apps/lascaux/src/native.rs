//! Desktop file access through native dialogs and the filesystem.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use lascaux_ui::{FileEvent, Platform, ProjectSave, Reply};
use rfd::{AsyncFileDialog, FileHandle};

struct ProjectPaths {
    current: Option<PathBuf>,
    pending: Option<PathBuf>,
}

/// Runs each dialog on its own thread so the window keeps drawing.
pub struct NativePlatform {
    paths: Arc<Mutex<ProjectPaths>>,
}

impl NativePlatform {
    pub fn new() -> Self {
        Self {
            paths: Arc::new(Mutex::new(ProjectPaths {
                current: None,
                pending: None,
            })),
        }
    }
}

impl Platform for NativePlatform {
    fn open_file(&self, reply: Reply) {
        let paths = Arc::clone(&self.paths);
        thread::spawn(move || {
            let event = match pollster::block_on(open_dialog().pick_file()) {
                Some(file) => {
                    paths.lock().expect("project path lock").pending =
                        Some(file.path().to_path_buf());
                    read(&file)
                }
                None => FileEvent::Cancelled,
            };
            reply.send(event);
        });
    }

    fn export_png(&self, file_name: String, bytes: Vec<u8>, reply: Reply) {
        thread::spawn(move || {
            let dialog = png_dialog().set_file_name(file_name);
            let event = match pollster::block_on(dialog.save_file()) {
                Some(file) => write_png(file.path(), &bytes),
                None => FileEvent::Cancelled,
            };
            reply.send(event);
        });
    }

    fn save_project(&self, save: ProjectSave, bytes: Vec<u8>, reply: Reply) {
        let paths = Arc::clone(&self.paths);
        thread::spawn(move || {
            let suggested = match &save {
                ProjectSave::Save { suggested_name } | ProjectSave::SaveAs { suggested_name } => {
                    suggested_name.clone()
                }
            };
            let current = match &save {
                ProjectSave::Save { .. } => {
                    paths.lock().expect("project path lock").current.clone()
                }
                ProjectSave::SaveAs { .. } => None,
            };
            let event = if let Some(path) = current {
                store_project(&paths, &path, &bytes)
            } else {
                let dialog = project_dialog().set_file_name(suggested);
                match pollster::block_on(dialog.save_file()) {
                    Some(file) => {
                        let path = ensure_lascaux(file.path());
                        store_project(&paths, &path, &bytes)
                    }
                    None => FileEvent::Cancelled,
                }
            };
            reply.send(event);
        });
    }

    fn bind_opened_project(&self, bound: bool) {
        let mut paths = self.paths.lock().expect("project path lock");
        if bound {
            paths.current = paths.pending.take();
        } else {
            paths.pending = None;
            paths.current = None;
        }
    }
}

fn open_dialog() -> AsyncFileDialog {
    AsyncFileDialog::new()
        .add_filter("Lascaux project", &["lascaux"])
        .add_filter("PNG image", &["png"])
}

fn png_dialog() -> AsyncFileDialog {
    AsyncFileDialog::new().add_filter("PNG image", &["png"])
}

fn project_dialog() -> AsyncFileDialog {
    AsyncFileDialog::new().add_filter("Lascaux project", &["lascaux"])
}

fn read(file: &FileHandle) -> FileEvent {
    match std::fs::read(file.path()) {
        Ok(bytes) => FileEvent::Opened {
            file_name: file.file_name(),
            bytes,
        },
        Err(error) => {
            FileEvent::Failed(format!("could not read {}: {error}", file.path().display()))
        }
    }
}

fn write_png(path: &Path, bytes: &[u8]) -> FileEvent {
    match std::fs::write(path, bytes) {
        Ok(()) => FileEvent::Exported {
            file_name: path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("image.png")
                .to_string(),
        },
        Err(error) => FileEvent::Failed(format!("could not write {}: {error}", path.display())),
    }
}

fn store_project(paths: &Mutex<ProjectPaths>, path: &Path, bytes: &[u8]) -> FileEvent {
    match atomic_write(path, bytes) {
        Ok(()) => {
            let file_name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("project.lascaux")
                .to_string();
            paths.lock().expect("project path lock").current = Some(path.to_path_buf());
            FileEvent::ProjectSaved { file_name }
        }
        Err(error) => FileEvent::Failed(format!("could not write {}: {error}", path.display())),
    }
}

fn ensure_lascaux(path: &Path) -> PathBuf {
    match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("lascaux") => path.to_path_buf(),
        _ => {
            let mut name = path.as_os_str().to_owned();
            name.push(".lascaux");
            PathBuf::from(name)
        }
    }
}

fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = sibling(path, ".tmp");
    let aside = sibling(path, ".aside");
    if !path.exists() && aside.exists() {
        std::fs::rename(&aside, path)?;
    }
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    if let Err(error) = replace_file(&tmp, path, &aside) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        && let Ok(dir) = std::fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn replace_file(tmp: &Path, path: &Path, aside: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        if path.exists() {
            std::fs::rename(path, aside)?;
        }
        if let Err(error) = std::fs::rename(tmp, path) {
            if aside.exists() {
                let _ = std::fs::rename(aside, path);
            }
            return Err(error);
        }
        let _ = std::fs::remove_file(aside);
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = aside;
        std::fs::rename(tmp, path)
    }
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::atomic_write;

    #[test]
    fn atomic_write_replaces_the_file_and_removes_the_temporary() {
        let dir = std::env::temp_dir().join(format!(
            "lascaux-atomic-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("painting.lascaux");
        std::fs::write(&path, b"old").unwrap();
        atomic_write(&path, b"new bytes").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new bytes");
        assert!(!sibling_exists(&path, ".tmp"));
        assert!(!sibling_exists(&path, ".aside"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn sibling_exists(path: &std::path::Path, suffix: &str) -> bool {
        super::sibling(path, suffix).exists()
    }
}
