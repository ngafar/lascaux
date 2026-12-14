//! Desktop file access through native dialogs and the filesystem.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use lascaux_generate::{ImageProvider, OpenAiProvider};
use lascaux_ui::{
    FileEvent, GenerationAvailability, GenerationReply, GenerationRequest, Platform, ProjectSave,
    Reply,
};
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

    fn import_png(&self, reply: Reply) {
        thread::spawn(move || {
            let event = match pollster::block_on(png_dialog().pick_file()) {
                Some(file) => read(&file),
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

    fn generation_availability(&self) -> GenerationAvailability {
        if OpenAiProvider::credentials_available() {
            GenerationAvailability::Available
        } else {
            GenerationAvailability::Unavailable(
                "Set OPENAI_API_KEY to generate images in this window.",
            )
        }
    }

    fn start_generation(
        &self,
        request: GenerationRequest,
        cancel: Arc<AtomicBool>,
        reply: GenerationReply,
    ) {
        thread::spawn(move || {
            if cancel.load(Ordering::Relaxed) {
                reply.fail("generation was cancelled");
                return;
            }
            let result = match OpenAiProvider::from_env() {
                Ok(provider) => provider
                    .generate(&request, &cancel)
                    .map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            if cancel.load(Ordering::Relaxed) {
                reply.fail("generation was cancelled");
                return;
            }
            match result {
                Ok(png) => reply.succeed(png),
                Err(message) => reply.fail(message),
            }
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
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let mut temp = tempfile::Builder::new()
        .prefix(".lascaux-")
        .suffix(".tmp")
        .tempfile_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    if let Ok(dir) = std::fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::thread;

    use super::atomic_write;

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lascaux-atomic-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &std::path::Path) -> Vec<String> {
        let mut names = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    #[test]
    fn atomic_write_replaces_the_file_and_leaves_other_names_alone() {
        let dir = scratch();
        let path = dir.join("painting.lascaux");
        fs::write(&path, b"old").unwrap();
        fs::write(dir.join("painting.lascaux.tmp"), b"keep").unwrap();
        fs::write(dir.join("painting.lascaux.aside"), b"keep-aside").unwrap();
        atomic_write(&path, b"new bytes").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new bytes");
        assert_eq!(fs::read(dir.join("painting.lascaux.tmp")).unwrap(), b"keep");
        assert_eq!(
            fs::read(dir.join("painting.lascaux.aside")).unwrap(),
            b"keep-aside"
        );
        assert_eq!(
            names(&dir),
            vec![
                "painting.lascaux".to_string(),
                "painting.lascaux.aside".to_string(),
                "painting.lascaux.tmp".to_string(),
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn simultaneous_saves_do_not_share_a_temporary_file() {
        let dir = scratch();
        let first = dir.join("one.lascaux");
        let second = dir.join("two.lascaux");
        fs::write(&first, b"one-old").unwrap();
        fs::write(&second, b"two-old").unwrap();
        thread::scope(|scope| {
            scope.spawn(|| atomic_write(&first, b"one-new").unwrap());
            scope.spawn(|| atomic_write(&second, b"two-new").unwrap());
        });
        assert_eq!(fs::read(&first).unwrap(), b"one-new");
        assert_eq!(fs::read(&second).unwrap(), b"two-new");
        assert_eq!(
            names(&dir),
            vec!["one.lascaux".to_string(), "two.lascaux".to_string()]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_replacement_keeps_the_previous_file_and_removes_the_temporary() {
        let dir = scratch();
        let dest = dir.join("not-a-file");
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("inside"), b"stay").unwrap();
        assert!(atomic_write(&dest, b"new").is_err());
        assert!(dest.is_dir());
        assert_eq!(fs::read(dest.join("inside")).unwrap(), b"stay");
        assert_eq!(names(&dir), vec!["not-a-file".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_directory_creates_nothing() {
        let dir = scratch();
        let missing = dir.join("missing").join("painting.lascaux");
        assert!(atomic_write(&missing, b"new").is_err());
        assert!(names(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
