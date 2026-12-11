use std::sync::mpsc;

/// The shell keeps the real path or browser file handle. The window only
/// supplies the name to suggest.
pub enum ProjectSave {
    /// Overwrite the shell's current project, or ask when it has none.
    Save { suggested_name: String },
    /// Always ask for a new file.
    SaveAs { suggested_name: String },
}

/// File access the desktop or browser shell supplies.
///
/// Each request receives one [`Reply`]. The shell answers it once, from any thread.
pub trait Platform {
    /// Asks the user for a PNG or `.lascaux` file and answers with [`FileEvent::Opened`].
    fn open_file(&self, reply: Reply);

    /// Asks the user for a PNG and answers with [`FileEvent::Opened`].
    /// This does not record a project path.
    fn import_png(&self, reply: Reply);

    /// Saves `bytes` under a name the user picks, suggesting `file_name`, and
    /// answers with [`FileEvent::Exported`] when the bytes are stored.
    /// A download that only started answers with [`FileEvent::DownloadStarted`].
    fn export_png(&self, file_name: String, bytes: Vec<u8>, reply: Reply);

    /// [`FileEvent::ProjectSaved`] means the bytes were stored.
    /// [`FileEvent::DownloadStarted`] means a download started and the file may not exist.
    fn save_project(&self, save: ProjectSave, bytes: Vec<u8>, reply: Reply);

    /// `bound` is true when the window installed a `.lascaux` file from the last open.
    /// `bound` is false when the window installed a PNG or a new document.
    fn bind_opened_project(&self, bound: bool);

    /// The browser shell warns before the tab closes while this is true.
    fn set_unsaved(&self, _unsaved: bool) {}
}

/// The answer to one [`Platform`] request.
pub enum FileEvent {
    Opened { file_name: String, bytes: Vec<u8> },
    Exported { file_name: String },
    ProjectSaved { file_name: String },
    DownloadStarted { file_name: String },
    Cancelled,
    Failed(String),
}

/// One answer to one request. `Send`, so a native thread can own it.
///
/// [`Reply::send`] delivers the event and requests a repaint. Dropping the reply
/// unsent delivers [`FileEvent::Cancelled`].
pub struct Reply {
    sender: Option<mpsc::Sender<FileEvent>>,
    ctx: egui::Context,
}

impl Reply {
    pub(crate) fn new(sender: mpsc::Sender<FileEvent>, ctx: egui::Context) -> Self {
        Self {
            sender: Some(sender),
            ctx,
        }
    }

    pub fn send(mut self, event: FileEvent) {
        self.deliver(event);
    }

    fn deliver(&mut self, event: FileEvent) {
        let Some(sender) = self.sender.take() else {
            return;
        };
        // A closed window drops the receiver, and then nobody waits for the answer.
        if sender.send(event).is_ok() {
            self.ctx.request_repaint();
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        self.deliver(FileEvent::Cancelled);
    }
}
