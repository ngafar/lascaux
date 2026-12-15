use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};

pub use lascaux_generate::{GenerationRequest, ProviderListing};
use lascaux_generate::{ProviderRegistry, generate_with};
use lascaux_studio::{DocumentId, EncodedStudio, FileAssociation, StudioImage};

/// The image a provider returned for one request.
pub(crate) struct GenerationDone {
    pub id: u64,
    pub result: Result<Vec<u8>, String>,
}

/// The shell keeps one project path or browser file handle per document.
/// The window supplies the document and the name to suggest.
pub enum ProjectSave {
    /// Overwrite this document's project, or ask when it has none.
    Save {
        document: DocumentId,
        suggested_name: String,
    },
    /// Always ask for a new file for this document.
    SaveAs {
        document: DocumentId,
        suggested_name: String,
    },
}

impl ProjectSave {
    pub fn document(&self) -> DocumentId {
        match self {
            Self::Save { document, .. } | Self::SaveAs { document, .. } => *document,
        }
    }
}

/// Project destinations for the open documents.
///
/// `pending` is the path or handle from an open that has not been bound yet.
/// Binding one document does not change another document's destination.
/// A finished save records a destination only while that document is still open.
pub struct ProjectDestinations<T> {
    destinations: BTreeMap<u64, T>,
    open: BTreeSet<u64>,
    pending: Option<T>,
}

impl<T> Default for ProjectDestinations<T> {
    fn default() -> Self {
        Self {
            destinations: BTreeMap::new(),
            open: BTreeSet::new(),
            pending: None,
        }
    }
}

impl<T> ProjectDestinations<T> {
    /// Remembers the file chosen by an in-flight open.
    pub fn remember_pending(&mut self, value: T) {
        self.pending = Some(value);
    }

    /// Drops an in-flight open that did not become a document.
    pub fn clear_pending(&mut self) {
        self.pending = None;
    }

    /// `bound` stores the pending file on `document`. Otherwise that document
    /// has no project file, and the pending file is dropped.
    /// Either way, `document` is open and a later save may record its file.
    pub fn bind(&mut self, document: DocumentId, bound: bool) {
        self.open.insert(document.raw());
        if bound {
            if let Some(value) = self.pending.take() {
                self.destinations.insert(document.raw(), value);
            }
        } else {
            self.pending = None;
            self.destinations.remove(&document.raw());
        }
    }

    /// Open documents that have a stored destination.
    pub fn stored(&self) -> Vec<(u64, &T)> {
        self.destinations
            .iter()
            .map(|(id, value)| (*id, value))
            .collect()
    }

    /// The file Save should overwrite for `document`.
    pub fn destination(&self, document: DocumentId) -> Option<&T> {
        self.destinations.get(&document.raw())
    }

    /// Records the file a successful save wrote for `document`.
    /// A document that has already closed does not get the entry back.
    pub fn remember(&mut self, document: DocumentId, value: T) {
        if self.open.contains(&document.raw()) {
            self.destinations.insert(document.raw(), value);
        }
    }

    /// Records `value` for an open document, including one restored from the studio.
    pub fn insert(&mut self, document: DocumentId, value: T) {
        self.open.insert(document.raw());
        self.destinations.insert(document.raw(), value);
    }

    /// Forgets `document` after it closes.
    pub fn release(&mut self, document: DocumentId) {
        self.open.remove(&document.raw());
        self.destinations.remove(&document.raw());
    }

    /// Drops every destination. The next studio must register its own files.
    pub fn clear(&mut self) {
        self.destinations.clear();
        self.open.clear();
        self.pending = None;
    }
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
    /// Either call changes only `document`'s destination.
    fn bind_opened_project(&self, document: DocumentId, bound: bool);

    /// Drops the project destination for a document that closed.
    fn release_document(&self, _document: DocumentId) {}

    /// The browser shell warns before the tab closes while this is true.
    fn set_unsaved(&self, _unsaved: bool) {}

    /// Providers the panel can offer. The default is the built-in registry.
    /// A shell with no HTTP client still lists providers so the panel can show
    /// why they are unavailable. The list is not stored in the document.
    fn generation_providers(&self) -> Vec<ProviderListing> {
        ProviderRegistry::builtin().list()
    }

    /// Starts one generation. The shell answers `reply` once, from any thread.
    /// `cancel` is set when the user cancels. A set flag must not insert a layer.
    ///
    /// The default runs on the caller. The desktop shell overrides this and
    /// moves the same resolution onto a worker thread. `provider_id` and
    /// `model_id` come from [`Self::generation_providers`].
    fn start_generation(
        &self,
        provider_id: String,
        model_id: String,
        request: GenerationRequest,
        cancel: Arc<AtomicBool>,
        reply: GenerationReply,
    ) {
        match generate_with(
            &ProviderRegistry::builtin(),
            Some(&provider_id),
            Some(&model_id),
            &request,
            &cancel,
        ) {
            Ok(png) => reply.succeed(png),
            Err(error) => reply.fail(error.to_string()),
        }
    }

    /// The shell keeps a studio across launches. The test shell does not.
    fn stores_studio(&self) -> bool {
        false
    }

    /// The studio from the last successful store, or nothing on a first launch.
    /// `generation` is the newest checkpoint generation the store has seen.
    fn load_studio(&self) -> Result<Option<LoadedStudio>, String> {
        Ok(None)
    }

    /// This process may write the studio. A second window returns false.
    fn studio_is_writer(&self) -> bool {
        true
    }

    /// Stores the studio without blocking the window. `reply` is answered once.
    fn save_studio(&self, generation: u64, _encoded: EncodedStudio, reply: PersistReply) {
        let _ = generation;
        reply.fail("studio storage is not available");
    }

    /// Stores the studio before the window closes.
    /// [`StudioStored::Stale`] means nothing was written.
    fn save_studio_now(
        &self,
        _generation: u64,
        _encoded: EncodedStudio,
    ) -> Result<StudioStored, String> {
        Err("studio storage is not available".to_string())
    }

    /// The external project file for `document`, if this shell has one.
    fn file_association(&self, _document: DocumentId) -> FileAssociation {
        FileAssociation::None
    }

    /// Puts a restored association back. `false` means the external file is missing.
    fn restore_file(&self, _document: DocumentId, _association: &FileAssociation) -> bool {
        true
    }

    /// Writes a portable studio file the user chooses. The live studio stays.
    fn save_backup(&self, _file_name: String, _bytes: Vec<u8>, reply: Reply) {
        reply.send(FileEvent::Cancelled);
    }

    /// Asks for a portable studio file.
    fn open_backup(&self, reply: Reply) {
        reply.send(FileEvent::Cancelled);
    }

    /// Drops file destinations from the studio that is being replaced.
    fn retire_studio(&self) {}

    /// The shell cannot finish a studio write before the call returns.
    fn studio_write_is_async(&self) -> bool {
        false
    }
}

/// The answer to one studio write.
pub struct PersistReply {
    generation: u64,
    sender: Option<mpsc::Sender<PersistResult>>,
    ctx: egui::Context,
}

/// One finished studio write.
pub struct PersistResult {
    pub generation: u64,
    pub result: Result<StudioStored, String>,
}

/// A studio read back from the store, with the generation the next write must pass.
pub struct LoadedStudio {
    pub image: StudioImage,
    pub generation: u64,
}

/// Whether a studio write replaced the stored checkpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StudioStored {
    Stored,
    /// An older write was ignored. `committed` is the generation that remains stored.
    Stale {
        committed: u64,
    },
}

impl PersistReply {
    pub(crate) fn new(
        generation: u64,
        sender: mpsc::Sender<PersistResult>,
        ctx: egui::Context,
    ) -> Self {
        Self {
            generation,
            sender: Some(sender),
            ctx,
        }
    }

    pub fn succeed(mut self) {
        self.deliver(Ok(StudioStored::Stored));
    }

    pub fn stale(mut self, committed: u64) {
        self.deliver(Ok(StudioStored::Stale { committed }));
    }

    pub fn fail(mut self, message: impl Into<String>) {
        self.deliver(Err(message.into()));
    }

    fn deliver(&mut self, result: Result<StudioStored, String>) {
        let Some(sender) = self.sender.take() else {
            return;
        };
        if sender
            .send(PersistResult {
                generation: self.generation,
                result,
            })
            .is_ok()
        {
            self.ctx.request_repaint();
        }
    }
}

impl Drop for PersistReply {
    fn drop(&mut self) {
        self.deliver(Err("the studio write was dropped".to_string()));
    }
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

/// One answer to one generation. Dropping it unsent reports cancellation.
pub struct GenerationReply {
    id: u64,
    sender: Option<mpsc::Sender<GenerationDone>>,
    ctx: egui::Context,
}

impl GenerationReply {
    pub(crate) fn new(id: u64, sender: mpsc::Sender<GenerationDone>, ctx: egui::Context) -> Self {
        Self {
            sender: Some(sender),
            ctx,
            id,
        }
    }

    pub fn succeed(mut self, png: Vec<u8>) {
        self.deliver(Ok(png));
    }

    pub fn fail(mut self, message: impl Into<String>) {
        self.deliver(Err(message.into()));
    }

    fn deliver(&mut self, result: Result<Vec<u8>, String>) {
        let Some(sender) = self.sender.take() else {
            return;
        };
        if sender
            .send(GenerationDone {
                id: self.id,
                result,
            })
            .is_ok()
        {
            self.ctx.request_repaint();
        }
    }
}

impl Drop for GenerationReply {
    fn drop(&mut self) {
        self.deliver(Err("generation was cancelled".to_string()));
    }
}
