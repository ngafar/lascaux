use std::sync::mpsc;

/// File access the desktop or browser shell supplies.
///
/// Each request receives one [`Reply`]. The shell answers it once, from any thread.
pub trait Platform {
    /// Asks the user for a PNG file and answers with [`FileEvent::Opened`].
    fn open_png(&self, reply: Reply);

    /// Saves `bytes` under a name the user picks, suggesting `file_name`, and
    /// answers with [`FileEvent::Exported`].
    fn export_png(&self, file_name: String, bytes: Vec<u8>, reply: Reply);

    /// The browser shell warns before the tab closes while this is true.
    fn set_unsaved(&self, _unsaved: bool) {}
}

/// The answer to one [`Platform`] request.
pub enum FileEvent {
    Opened { file_name: String, bytes: Vec<u8> },
    Exported { file_name: String },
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
