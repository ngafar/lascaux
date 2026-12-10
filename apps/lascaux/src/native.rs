//! Desktop file access through native dialogs and the filesystem.

use std::thread;

use lascaux_ui::{FileEvent, Platform, Reply};
use rfd::{AsyncFileDialog, FileHandle};

/// Runs each dialog on its own thread so the window keeps drawing.
pub struct NativePlatform;

impl Platform for NativePlatform {
    fn open_png(&self, reply: Reply) {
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
                Some(file) => write(&file, &bytes),
                None => FileEvent::Cancelled,
            };
            reply.send(event);
        });
    }
}

fn png_dialog() -> AsyncFileDialog {
    AsyncFileDialog::new().add_filter("PNG image", &["png"])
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

fn write(file: &FileHandle, bytes: &[u8]) -> FileEvent {
    match std::fs::write(file.path(), bytes) {
        Ok(()) => FileEvent::Exported {
            file_name: file.file_name(),
        },
        Err(error) => FileEvent::Failed(format!(
            "could not write {}: {error}",
            file.path().display()
        )),
    }
}
