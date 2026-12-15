//! Editing sessions for more than one document.
//!
//! A [`Studio`] owns those sessions. A [`World`] places the workspace windows
//! that show them. Neither draws, opens a window, talks to a browser, or stores
//! files. Zoom and pan stay on the view in the frontend. See `docs/studio.md`
//! and `docs/workspace.md`.

mod objects;
mod residency;
mod world;

use std::collections::BTreeMap;

use lascaux_engine::{Command, DEFAULT_HISTORY_BUDGET, Document, EngineError, Session};
use thiserror::Error;

/// Identity of one open document.
///
/// A studio mints these starting at 1 and never reuses one, including after
/// [`Studio::close`]. Layer ids and revisions start over in each session, so a
/// cache or a finished command names the document as well as the local value.
///
/// A `.lascaux` file does not store this id. Residency, when it exists, has to
/// persist every open id and the next id this studio would mint. Restored ids
/// must not be minted again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DocumentId(u64);

impl DocumentId {
    /// The number this studio assigned. It is unique among ids that studio has minted.
    pub fn raw(self) -> u64 {
        self.0
    }

    pub(crate) fn from_raw(raw: u64) -> Self {
        Self(raw)
    }
}

/// A value that is only meaningful inside one document.
///
/// Two sessions can both have layer id 1 and revision 0. Those values compare
/// equal on their own and name different pixels. A cache key is a [`DocumentScope`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DocumentScope<T> {
    pub document: DocumentId,
    pub value: T,
}

impl<T> DocumentScope<T> {
    pub fn new(document: DocumentId, value: T) -> Self {
        Self { document, value }
    }
}

/// Failure from a studio operation.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum StudioError {
    /// `id` is not an open document in this studio.
    #[error("no such document")]
    UnknownDocument,
    /// The command failed. The sessions are unchanged.
    #[error(transparent)]
    Engine(#[from] EngineError),
}

/// Bytes of undo and redo the open documents share.
///
/// One document may use all of it. Each added document receives an equal share,
/// and the sessions already open shrink to that share.
pub const STUDIO_HISTORY_BUDGET: u64 = DEFAULT_HISTORY_BUDGET;

/// The open documents and which one is current.
///
/// [`Studio::open`] adds a session and makes it current. It does not close any
/// other session. [`Studio::execute`] addresses a document by id, including one
/// that is not current.
#[derive(Clone, Debug)]
pub struct Studio {
    next_id: u64,
    history_budget: u64,
    order: Vec<DocumentId>,
    active: Option<DocumentId>,
    sessions: BTreeMap<DocumentId, Session>,
}

impl Default for Studio {
    fn default() -> Self {
        Self::new()
    }
}

impl Studio {
    /// No open documents. Their histories share [`STUDIO_HISTORY_BUDGET`].
    pub fn new() -> Self {
        Self::with_history_budget(STUDIO_HISTORY_BUDGET)
    }

    /// No open documents. Open sessions share `history_budget` bytes of history.
    pub fn with_history_budget(history_budget: u64) -> Self {
        Self {
            next_id: 1,
            history_budget,
            order: Vec::new(),
            active: None,
            sessions: BTreeMap::new(),
        }
    }

    /// Starts a session for `document` and makes it the active document.
    ///
    /// Other sessions stay open, with their histories. Every open session then
    /// receives an equal share of the studio history budget. The new id has not
    /// been used in this studio before.
    pub fn open(&mut self, document: Document) -> DocumentId {
        let id = DocumentId(self.next_id);
        self.next_id = self.next_id.checked_add(1).expect("document ids exhausted");
        self.sessions.insert(id, Session::new(document));
        self.order.push(id);
        self.active = Some(id);
        self.share_history_budget();
        id
    }

    fn share_history_budget(&mut self) {
        let count = self.sessions.len() as u64;
        if count == 0 {
            return;
        }
        let each = self.history_budget / count;
        for session in self.sessions.values_mut() {
            session.set_history_budget(each);
        }
    }

    /// Drops one session.
    ///
    /// When that session is active, the document before it in [`Self::documents`]
    /// becomes active, or the one after it when it was first. The last close
    /// leaves no active document. Other sessions keep their pixels and history.
    pub fn close(&mut self, id: DocumentId) -> Result<(), StudioError> {
        let Some(index) = self.order.iter().position(|open| *open == id) else {
            return Err(StudioError::UnknownDocument);
        };
        self.order.remove(index);
        self.sessions.remove(&id);
        self.share_history_budget();
        if self.active == Some(id) {
            self.active = index
                .checked_sub(1)
                .and_then(|previous| self.order.get(previous).copied())
                .or_else(|| self.order.get(index).copied());
        }
        Ok(())
    }

    /// Makes `id` the active document without changing any session.
    pub fn switch(&mut self, id: DocumentId) -> Result<(), StudioError> {
        if !self.sessions.contains_key(&id) {
            return Err(StudioError::UnknownDocument);
        }
        self.active = Some(id);
        Ok(())
    }

    /// The document [`Studio::open`] or [`Studio::switch`] selected, if any remain.
    pub fn active(&self) -> Option<DocumentId> {
        self.active
    }

    /// Open documents in the order they were opened, oldest first.
    pub fn documents(&self) -> impl Iterator<Item = DocumentId> + '_ {
        self.order.iter().copied()
    }

    /// Whether `id` still names an open session.
    pub fn is_open(&self, id: DocumentId) -> bool {
        self.sessions.contains_key(&id)
    }

    pub fn session(&self, id: DocumentId) -> Result<&Session, StudioError> {
        self.sessions.get(&id).ok_or(StudioError::UnknownDocument)
    }

    pub(crate) fn next_document_id(&self) -> u64 {
        self.next_id
    }

    pub(crate) fn budget(&self) -> u64 {
        self.history_budget
    }

    /// Restores open sessions. `next_id` is the next id the studio would mint.
    pub(crate) fn from_restored(
        next_id: u64,
        history_budget: u64,
        order: Vec<DocumentId>,
        active: Option<DocumentId>,
        sessions: BTreeMap<DocumentId, Session>,
    ) -> Self {
        Self {
            next_id,
            history_budget,
            order,
            active,
            sessions,
        }
    }

    /// Applies `command` to `id`.
    ///
    /// The active document is not consulted. A missing id leaves every session
    /// unchanged. A command error leaves every session unchanged.
    pub fn execute(&mut self, id: DocumentId, command: Command) -> Result<(), StudioError> {
        let session = self
            .sessions
            .get_mut(&id)
            .ok_or(StudioError::UnknownDocument)?;
        session.execute(command)?;
        Ok(())
    }
}

pub use objects::{
    ArtworkDuplicate, BrushSpec, Capability, Catalog, Inspection, ObjectError, ObjectIdentity,
    ObjectType, Property, PropertyId, PropertyValue, Removed,
};
#[cfg(not(target_arch = "wasm32"))]
pub use residency::DirectoryStore;
pub use residency::{
    CaptureCache, DocumentChrome, EncodedStudio, FileAssociation, ResidencyError, RestoredStudio,
    StudioChrome, StudioImage, ToolChrome, ViewChrome, blob_matches, capture_studio,
    checkpoint_generation, from_portable, mode_label, referenced_blobs, restore_studio,
    to_portable,
};
pub use world::{
    GestureKind, GestureState, ObjectId, ObjectRole, OpenedView, ResizeEdge, SNAP_DISTANCE,
    TITLE_BAR, ViewId, World, WorldError, WorldPoint, WorldRect,
};
