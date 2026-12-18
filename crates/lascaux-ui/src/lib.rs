//! Editor window for Lascaux.
//!
//! The window is a workspace of floating views over a [`Studio`]. Resize, rotate,
//! blur, layer edits, paint, selection, undo, and redo call [`Studio::execute`] for the document
//! on screen. New and Open add a document. Close removes one. The active layer belongs to that
//! document. Choosing a layer leaves the session unchanged.
//! Open, Import as Layer, Save, Save As, and Export reach files through the shell's [`Platform`].
//! Saving a project does not add a history entry.

mod canvas;
mod dialogs;
mod generate;
mod layers;
mod menu;
mod options;
mod painting;
mod panels;
mod platform;
mod selection;
mod shortcuts;
mod space;
mod toolbar;

use std::collections::BTreeMap;
use std::mem::replace;
use std::sync::mpsc;
#[cfg(not(target_arch = "wasm32"))]
use std::thread;
// `std::time::Instant` panics on wasm32-unknown-unknown. Autosave runs there.
use web_time::{Duration, Instant};

use lascaux_engine::{
    Command, Document, LayerId, Revision, Rgba, SelectionMode, document_from_png,
    document_from_project, png_bytes, project_bytes, raster_from_png,
};
pub use lascaux_studio::DocumentId;
use lascaux_studio::{
    CaptureCache, DocumentChrome, EncodedStudio, FileAssociation, ObjectId, Studio, StudioChrome,
    StudioImage, ToolChrome, ViewChrome, ViewId, World, WorldRect, capture_studio, from_portable,
    mode_label, restore_studio, to_portable,
};

use canvas::Canvas;
pub(crate) use dialogs::{Discard, Modal};
use painting::{BrushSettings, Painting};
pub use platform::{
    FileEvent, GenerationReply, GenerationRequest, LoadedStudio, PersistReply, PersistResult,
    Platform, ProjectDestinations, ProjectSave, Reply, StudioStored,
};
use selection::Selecting;

const UNTITLED: &str = "untitled.png";
const OTHER_WINDOW: &str =
    "Another Lascaux window is using this studio. This window will not change it.";
const PERSIST_DELAY: Duration = Duration::from_millis(400);

/// File name, saved revision, and the layer being edited for one open document.
///
/// Every open document has one of these, whether or not it is on screen.
struct DocumentContext {
    file_name: String,
    export_name: String,
    project_name: Option<String>,
    /// Revision last opened, created, or written by a confirmed project save.
    saved: Revision,
    status: String,
    active: LayerId,
    name_draft: Option<String>,
    opacity_draft: Option<f32>,
}

struct LascauxApp {
    /// Open editing sessions. `document_id` is the focused artwork, if one is in front.
    studio: Studio,
    /// Frames, stacking, and which view owns the pointer. Not the pixels.
    world: World,
    document_id: Option<DocumentId>,
    /// One context per open document. Visibility does not change the shape.
    contexts: BTreeMap<DocumentId, DocumentContext>,
    /// Zoom, pan, and textures for each view. The tool is `tool`.
    views: BTreeMap<ViewId, Canvas>,
    /// Top-left of the workspace in screen points. Window frames are stored without it.
    workspace_origin: egui::Pos2,
    /// The first frame places windows in the real workspace size.
    arranged: bool,
    platform: Box<dyn Platform>,
    /// The tool the artist is holding. It is not stored on a canvas.
    tool: canvas::Tool,
    /// Status when no document is open, such as a result for a document that closed.
    window_status: String,
    brush: BrushSettings,
    painting: Painting,
    selection_mode: SelectionMode,
    selecting: Selecting,
    file_task: Option<FileTask>,
    modal: Modal,
    next_generation: u64,
    generate: generate::GenerateUi,
    ctx: egui::Context,
    sender: mpsc::Sender<FileEvent>,
    events: mpsc::Receiver<FileEvent>,
    gen_sender: mpsc::Sender<platform::GenerationDone>,
    gen_events: mpsc::Receiver<platform::GenerationDone>,
    close_confirmed: bool,
    art_stamp: u64,
    art_cache: Option<CaptureCache>,
    generation: u64,
    stored_generation: u64,
    writing: Option<u64>,
    persist_error: Option<String>,
    persist_hold: bool,
    debounce: Option<Instant>,
    persist_sender: mpsc::Sender<PersistResult>,
    persist_events: mpsc::Receiver<PersistResult>,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pack_sender: mpsc::Sender<PackedStudio>,
    pack_events: mpsc::Receiver<PackedStudio>,
    seen_brush: BrushSettings,
    seen_tool: canvas::Tool,
    seen_mode: SelectionMode,
    /// Distinguishes a generation started before the studio was replaced.
    studio_epoch: u64,
    pending_restore: Option<lascaux_studio::RestoredStudio>,
    restore_when_stored: bool,
}

struct PackedStudio {
    generation: u64,
    stamp: u64,
    encoded: Result<(EncodedStudio, CaptureCache), String>,
}

/// The platform request whose [`Reply`] has not arrived. At most one at a time.
enum FileTask {
    Opening,
    Importing {
        document: DocumentId,
    },
    Exporting {
        document: DocumentId,
    },
    Saving {
        document: DocumentId,
        revision: Revision,
    },
    ExportingStudio,
    RestoringStudio,
}

impl LascauxApp {
    fn new(platform: Box<dyn Platform>, ctx: egui::Context) -> Self {
        let (sender, events) = mpsc::channel();
        let (gen_sender, gen_events) = mpsc::channel();
        let (persist_sender, persist_events) = mpsc::channel();
        let (pack_sender, pack_events) = mpsc::channel();
        let boot = platform.load_studio();
        let stores = platform.stores_studio();
        let mut app = Self {
            studio: Studio::new(),
            world: World::new(WorldRect::new(0.0, 0.0, 960.0, 600.0)),
            document_id: None,
            contexts: BTreeMap::new(),
            views: BTreeMap::new(),
            workspace_origin: egui::Pos2::ZERO,
            arranged: false,
            platform,
            tool: canvas::Tool::default(),
            window_status: String::new(),
            brush: BrushSettings::default(),
            painting: Painting::new(),
            selection_mode: SelectionMode::Replace,
            selecting: Selecting::new(),
            file_task: None,
            modal: Modal::None,
            next_generation: 1,
            generate: generate::GenerateUi::new(),
            ctx,
            sender,
            events,
            gen_sender,
            gen_events,
            close_confirmed: false,
            art_stamp: 0,
            art_cache: None,
            generation: 0,
            stored_generation: 0,
            writing: None,
            persist_error: None,
            persist_hold: false,
            debounce: None,
            persist_sender,
            persist_events,
            pack_sender,
            pack_events,
            seen_brush: BrushSettings::default(),
            seen_tool: canvas::Tool::default(),
            seen_mode: SelectionMode::Replace,
            studio_epoch: 1,
            pending_restore: None,
            restore_when_stored: false,
        };
        match boot {
            Ok(Some(loaded)) => {
                app.generation = loaded.generation;
                app.stored_generation = loaded.generation;
                match restore_studio(&loaded.image) {
                    Ok(restored) => app.install_restored(restored),
                    Err(error) => app.hold_studio(error.to_string()),
                }
            }
            Ok(None) if stores => {}
            Ok(None) => app.open_startup_document(),
            Err(error) => app.hold_studio(error),
        }
        if stores && !app.platform.studio_is_writer() {
            app.persist_hold = true;
            app.persist_error = Some(OTHER_WINDOW.to_string());
            app.set_focused_status(OTHER_WINDOW.to_string());
        }
        app
    }

    fn note_stale(&mut self, committed: u64) {
        if self.generation <= committed {
            self.generation = committed.wrapping_add(1);
        }
    }

    fn hold_studio(&mut self, message: String) {
        self.persist_hold = true;
        self.persist_error = Some(message.clone());
        self.window_status = message;
    }

    fn open_startup_document(&mut self) {
        let document_id = self.studio.open(startup_document());
        let session = self
            .studio
            .session(document_id)
            .expect("the window document is open");
        let saved = session.revision();
        let active = top_layer(session.document());
        self.contexts.insert(
            document_id,
            DocumentContext {
                file_name: UNTITLED.to_string(),
                export_name: UNTITLED.to_string(),
                project_name: None,
                saved,
                status: String::new(),
                active,
                name_draft: None,
                opacity_draft: None,
            },
        );
        let opened = self.world.open_view(document_id);
        self.views.insert(opened.view, Canvas::new());
        self.document_id = Some(document_id);
        let _ = self.world.take_changed();
        self.platform.bind_opened_project(document_id, false);
    }

    fn install_restored(&mut self, restored: lascaux_studio::RestoredStudio) {
        self.apply_restored(restored, true);
    }

    /// `bind_files` reconnects writable destinations. A portable backup does not.
    fn apply_restored(&mut self, restored: lascaux_studio::RestoredStudio, bind_files: bool) {
        self.studio = restored.studio;
        self.world = restored.world;
        self.arranged = true;
        self.contexts.clear();
        self.views.clear();
        self.tool = tool_from(&restored.chrome.tools.tool).unwrap_or_default();
        self.brush = BrushSettings {
            size: restored.chrome.tools.brush_size,
            color: restored.chrome.tools.brush_color,
            opacity: restored.chrome.tools.brush_opacity,
        };
        self.selection_mode = mode_from(&restored.chrome.tools.selection_mode);
        self.seen_brush = self.brush;
        self.seen_tool = self.tool;
        self.seen_mode = self.selection_mode;
        for document in restored.chrome.documents {
            let (missing, status_association) = if bind_files {
                (
                    !self
                        .platform
                        .restore_file(document.id, &document.association),
                    document.association.clone(),
                )
            } else {
                self.platform.bind_opened_project(document.id, false);
                (true, document.association.clone())
            };
            let status = if !bind_files {
                match &status_association {
                    FileAssociation::Path(path) => {
                        format!("{path} is not opened for writing. Save to choose a file.")
                    }
                    FileAssociation::Browser => {
                        "The browser file is not opened for writing. Save to choose a file."
                            .to_string()
                    }
                    FileAssociation::None => String::new(),
                }
            } else if missing {
                match &status_association {
                    FileAssociation::Path(path) => {
                        format!("{path} is missing. The painting is still in the studio.")
                    }
                    FileAssociation::Browser => {
                        "The saved file is missing. The painting is still in the studio."
                            .to_string()
                    }
                    FileAssociation::None => String::new(),
                }
            } else {
                String::new()
            };
            let active = LayerId::from_raw(document.active_layer);
            self.contexts.insert(
                document.id,
                DocumentContext {
                    file_name: document.file_name,
                    export_name: document.export_name,
                    project_name: document.project_name,
                    saved: Revision::from_raw(document.saved_revision),
                    status,
                    active,
                    name_draft: None,
                    opacity_draft: None,
                },
            );
        }
        for view in &restored.chrome.views {
            let mut canvas = Canvas::new();
            canvas.import_camera(view.fit, view.zoom, view.center_x, view.center_y);
            self.views.insert(ViewId::from_raw(view.view), canvas);
        }
        for id in self.studio.documents() {
            for view in self.world.views_of(id) {
                self.views.entry(view).or_insert_with(Canvas::new);
            }
        }
        self.document_id = self.world.focused_document();
        if let Some(id) = self.document_id {
            let _ = self.studio.switch(id);
        }
        let _ = self.world.take_changed();
        self.art_cache = None;
        // A restored backup is a new studio in this window. It does not make
        // a reader into the writer. A damaged file can be replaced by a
        // writer; another window's lock cannot.
        if self.platform.stores_studio() && !self.platform.studio_is_writer() {
            self.persist_hold = true;
            self.persist_error = Some(OTHER_WINDOW.to_string());
        } else {
            self.persist_hold = false;
            self.persist_error = None;
        }
    }

    fn store_blocked(&self) -> Option<String> {
        if self.platform.stores_studio() && !self.platform.studio_is_writer() {
            return Some(OTHER_WINDOW.to_string());
        }
        if self.persist_hold {
            return Some(
                self.persist_error
                    .clone()
                    .unwrap_or_else(|| "the studio file could not be read".to_string()),
            );
        }
        None
    }

    /// Cancels work that still names documents from the studio being replaced.
    fn retire_runtime(&mut self) {
        self.drop_preview_for_replaced_studio();
        self.cancel_generation();
        self.studio_epoch = self.studio_epoch.wrapping_add(1);
        self.file_task = None;
        while self.events.try_recv().is_ok() {}
        while self.gen_events.try_recv().is_ok() {}
        self.platform.retire_studio();
    }

    fn mark_art(&mut self) {
        self.art_stamp = self.art_stamp.wrapping_add(1);
        self.mark_chrome();
    }

    fn mark_chrome(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.debounce = Some(Instant::now());
    }

    fn studio_at_risk(&self) -> bool {
        self.platform.stores_studio()
            && (self.writing.is_some() || self.generation != self.stored_generation)
    }

    fn tool_chrome(&self) -> ToolChrome {
        ToolChrome {
            tool: tool_name(self.tool).to_string(),
            brush_size: self.brush.size,
            brush_color: self.brush.color,
            brush_opacity: self.brush.opacity,
            selection_mode: mode_label(self.selection_mode).to_string(),
        }
    }

    fn current_chrome(&self) -> StudioChrome {
        let documents = self
            .studio
            .documents()
            .filter_map(|id| {
                let context = self.contexts.get(&id)?;
                Some(DocumentChrome {
                    id,
                    file_name: context.file_name.clone(),
                    export_name: context.export_name.clone(),
                    project_name: context.project_name.clone(),
                    association: self.platform.file_association(id),
                    saved_revision: context.saved.raw(),
                    active_layer: context.active.raw(),
                })
            })
            .collect();
        let views = self
            .views
            .iter()
            .map(|(id, canvas)| {
                let (fit, zoom, center_x, center_y) = canvas.export_camera();
                ViewChrome {
                    view: id.raw(),
                    fit,
                    zoom,
                    center_x,
                    center_y,
                }
            })
            .collect();
        StudioChrome {
            documents,
            views,
            tools: self.tool_chrome(),
        }
    }

    fn encode_studio(&mut self) -> Result<EncodedStudio, String> {
        let chrome = self.current_chrome();
        capture_studio(
            &self.studio,
            &self.world,
            &chrome,
            &mut self.art_cache,
            self.art_stamp,
            self.generation,
        )
        .map_err(|error| error.to_string())
    }

    fn flush_studio(&mut self) -> Result<(), String> {
        if !self.platform.stores_studio() {
            return Ok(());
        }
        if let Some(blocked) = self.store_blocked() {
            return Err(blocked);
        }
        if self.generation == self.stored_generation && self.writing.is_none() {
            return Ok(());
        }
        let generation = self.generation;
        let encoded = self.encode_studio()?;
        if let StudioStored::Stale { committed } =
            self.platform.save_studio_now(generation, encoded)?
        {
            self.note_stale(committed);
            let generation = self.generation;
            let encoded = self.encode_studio()?;
            if let StudioStored::Stale { .. } =
                self.platform.save_studio_now(generation, encoded)?
            {
                return Err("the studio store kept a newer checkpoint".to_string());
            }
        }
        if let Some(cache) = self.art_cache.as_mut() {
            cache.mark_sent();
        }
        self.stored_generation = self.generation;
        self.writing = None;
        self.persist_error = None;
        self.debounce = None;
        Ok(())
    }

    fn observe_studio(&mut self) {
        if self.world.take_changed() {
            self.mark_chrome();
        }
        let mut view_changed = false;
        for canvas in self.views.values_mut() {
            if canvas.take_changed() {
                view_changed = true;
            }
        }
        if view_changed {
            self.mark_chrome();
        }
        if self.brush != self.seen_brush
            || self.tool != self.seen_tool
            || self.selection_mode != self.seen_mode
        {
            self.seen_brush = self.brush;
            self.seen_tool = self.tool;
            self.seen_mode = self.selection_mode;
            self.mark_chrome();
        }
    }

    fn poll_persist(&mut self) {
        while let Ok(packed) = self.pack_events.try_recv() {
            self.finish_pack(packed);
        }
        while let Ok(event) = self.persist_events.try_recv() {
            if self.writing == Some(event.generation) {
                self.writing = None;
            }
            match event.result {
                Ok(StudioStored::Stored) => {
                    if event.generation >= self.stored_generation {
                        self.stored_generation = event.generation;
                    }
                    if let Some(cache) = self.art_cache.as_mut() {
                        cache.mark_sent();
                    }
                    if event.generation >= self.generation {
                        self.persist_error = None;
                    }
                }
                Ok(StudioStored::Stale { committed }) => {
                    self.note_stale(committed);
                    self.debounce = Instant::now().checked_sub(PERSIST_DELAY);
                }
                Err(message) => {
                    if message.contains("missing stored pixels")
                        && let Some(cache) = self.art_cache.as_mut()
                    {
                        cache.resend();
                    }
                    if event.generation >= self.stored_generation {
                        self.persist_error = Some(message.clone());
                        self.surface_persist(message);
                    }
                }
            }
        }
        if self.restore_when_stored && !self.studio_at_risk() {
            self.complete_restore();
        }
    }

    fn surface_persist(&mut self, message: String) {
        if self.document_id.is_none() {
            self.window_status = message;
        } else if self.document_id.is_some_and(|id| {
            self.contexts
                .get(&id)
                .is_some_and(|context| context.status.is_empty())
        }) {
            self.set_focused_status(message);
        }
    }

    fn schedule_persist(&mut self, ctx: &egui::Context) {
        if self.store_blocked().is_some() {
            return;
        }
        if self.generation == self.stored_generation || self.writing.is_some() {
            return;
        }
        let Some(started) = self.debounce else {
            self.debounce = Some(Instant::now());
            ctx.request_repaint_after(PERSIST_DELAY);
            return;
        };
        if started.elapsed() < PERSIST_DELAY {
            ctx.request_repaint_after(PERSIST_DELAY.saturating_sub(started.elapsed()));
            return;
        }
        let generation = self.generation;
        let stamp = self.art_stamp;
        // A cache hit only rewrites names and frames. Packing changed pixels
        // is the slow part, and on the desktop it runs off this thread.
        let cache_hit = self
            .art_cache
            .as_ref()
            .is_some_and(|cache| cache.covers(stamp));
        if cfg!(not(target_arch = "wasm32")) && !cache_hit {
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.writing = Some(generation);
                self.debounce = None;
                let studio = self.studio.clone();
                let world = self.world.clone();
                let chrome = self.current_chrome();
                let sender = self.pack_sender.clone();
                let ctx = ctx.clone();
                thread::spawn(move || {
                    let mut cache = None;
                    let encoded =
                        capture_studio(&studio, &world, &chrome, &mut cache, stamp, generation)
                            .map_err(|error| error.to_string());
                    let message = match (encoded, cache) {
                        (Ok(encoded), Some(packed)) => PackedStudio {
                            generation,
                            stamp,
                            encoded: Ok((encoded, packed)),
                        },
                        (Err(message), _) => PackedStudio {
                            generation,
                            stamp,
                            encoded: Err(message),
                        },
                        (Ok(_), None) => PackedStudio {
                            generation,
                            stamp,
                            encoded: Err("the studio could not be packed".to_string()),
                        },
                    };
                    let _ = sender.send(message);
                    ctx.request_repaint();
                });
                return;
            }
        }
        let encoded = match self.encode_studio() {
            Ok(encoded) => encoded,
            Err(message) => {
                self.persist_error = Some(message.clone());
                self.surface_persist(message);
                self.debounce = Some(Instant::now());
                return;
            }
        };
        self.writing = Some(generation);
        self.debounce = None;
        self.platform.save_studio(
            generation,
            encoded,
            PersistReply::new(generation, self.persist_sender.clone(), self.ctx.clone()),
        );
    }

    fn finish_pack(&mut self, packed: PackedStudio) {
        if self.writing != Some(packed.generation) {
            return;
        }
        // The artist edited while the previous pixels were packing. Keep the
        // newer studio and pack that instead of storing the older one.
        if packed.stamp != self.art_stamp {
            self.writing = None;
            self.debounce = Some(Instant::now());
            return;
        }
        let (encoded, cache) = match packed.encoded {
            Ok(packed) => packed,
            Err(message) => {
                self.writing = None;
                self.persist_error = Some(message.clone());
                self.surface_persist(message);
                self.debounce = Some(Instant::now());
                return;
            }
        };
        self.art_cache = Some(cache);
        self.platform.save_studio(
            packed.generation,
            encoded,
            PersistReply::new(
                packed.generation,
                self.persist_sender.clone(),
                self.ctx.clone(),
            ),
        );
    }

    fn context(&self) -> &DocumentContext {
        let id = self.document_id.expect("a document is open");
        self.contexts
            .get(&id)
            .expect("an open document keeps its context")
    }

    fn context_mut(&mut self) -> &mut DocumentContext {
        let id = self.document_id.expect("a document is open");
        self.contexts
            .get_mut(&id)
            .expect("an open document keeps its context")
    }

    fn context_for_mut(&mut self, id: DocumentId) -> Option<&mut DocumentContext> {
        if self.studio.is_open(id) {
            self.contexts.get_mut(&id)
        } else {
            None
        }
    }

    fn focused_view(&self) -> ViewId {
        self.world
            .focused_view()
            .expect("an artwork view is focused")
    }

    fn view_mut(&mut self) -> &mut Canvas {
        let id = self.focused_view();
        self.views
            .get_mut(&id)
            .expect("an open view keeps its canvas")
    }

    #[cfg(test)]
    fn view(&self) -> &Canvas {
        let id = self.focused_view();
        self.views.get(&id).expect("an open view keeps its canvas")
    }

    pub(crate) fn file_name(&self) -> &str {
        self.context().file_name.as_str()
    }

    pub(crate) fn status(&self) -> &str {
        if self.document_id.is_some() {
            self.context().status.as_str()
        } else {
            self.window_status.as_str()
        }
    }

    pub(crate) fn active(&self) -> LayerId {
        self.context().active
    }

    #[cfg(test)]
    fn export_name(&self) -> &str {
        self.context().export_name.as_str()
    }

    #[cfg(test)]
    fn project_name(&self) -> Option<&str> {
        self.context().project_name.as_deref()
    }

    pub(crate) fn tool(&self) -> canvas::Tool {
        self.tool
    }

    fn set_focused_status(&mut self, status: String) {
        if let Some(id) = self.document_id
            && let Some(context) = self.contexts.get_mut(&id)
        {
            context.status = status;
        } else {
            self.window_status = status;
        }
    }

    fn clear_focused_status(&mut self) {
        self.set_focused_status(String::new());
    }

    fn set_context_status(&mut self, id: DocumentId, status: String) {
        if let Some(context) = self.contexts.get_mut(&id) {
            context.status = status;
        } else if self.document_id.is_none() {
            self.window_status = status;
        }
    }

    fn session(&self) -> &lascaux_engine::Session {
        let id = self.document_id.expect("a document is open");
        self.studio
            .session(id)
            .expect("the window document is open")
    }

    pub(crate) fn show_actual_size(&mut self) {
        if self.document_id.is_none() {
            return;
        }
        let width = self.session().document().width();
        let height = self.session().document().height();
        self.view_mut().actual_size(width, height);
    }

    fn unsaved(&self) -> bool {
        self.document_id
            .is_some_and(|id| self.document_is_unsaved(id))
    }

    fn document_is_unsaved(&self, id: DocumentId) -> bool {
        let Some(context) = self.contexts.get(&id) else {
            return false;
        };
        self.studio
            .session(id)
            .is_ok_and(|session| session.revision() != context.saved)
    }

    fn unsaved_names(&self) -> Vec<String> {
        self.studio
            .documents()
            .filter(|id| self.document_is_unsaved(*id))
            .filter_map(|id| {
                self.contexts
                    .get(&id)
                    .map(|context| context.file_name.clone())
            })
            .collect()
    }

    fn any_unsaved(&self) -> bool {
        self.studio
            .documents()
            .any(|id| self.document_is_unsaved(id))
    }

    fn file_menu_enabled(&self) -> bool {
        self.file_task.is_none()
    }

    fn rotate(&mut self) {
        self.execute(Command::Rotate { degrees: 90.0 });
    }

    fn undo(&mut self) {
        self.execute(Command::Undo);
    }

    fn redo(&mut self) {
        self.execute(Command::Redo);
    }

    fn select_all(&mut self) {
        self.execute(Command::SelectAll);
    }

    fn deselect(&mut self) {
        self.execute(Command::Deselect);
    }

    fn invert_selection(&mut self) {
        self.execute(Command::InvertSelection);
    }

    fn cancel_gestures(&mut self) {
        self.painting.cancel();
        self.selecting.cancel();
    }

    fn execute_for(&mut self, id: DocumentId, command: Command) {
        if !self.studio.is_open(id) {
            return;
        }
        if self.document_id != Some(id) {
            self.document_id = Some(id);
            let _ = self.studio.switch(id);
            if let Some(object) = self.world.artwork_for(id) {
                let _ = self.world.focus(object);
            }
        }
        self.execute(command);
    }

    fn execute(&mut self, command: Command) {
        let Some(id) = self.document_id else {
            return;
        };
        self.cancel_gestures();
        match self.studio.execute(id, command) {
            Ok(()) => {
                self.mark_art();
                self.context_mut().status.clear();
                self.ensure_active();
            }
            Err(error) => self.context_mut().status = error.to_string(),
        }
    }

    fn ensure_active(&mut self) {
        let id = self.document_id.expect("a document is open");
        let active = self.contexts[&id].active;
        let still_there = self
            .studio
            .session(id)
            .expect("the window document is open")
            .document()
            .layer_ids()
            .any(|layer| layer == active);
        if still_there {
            return;
        }
        let top = top_layer(
            self.studio
                .session(id)
                .expect("the window document is open")
                .document(),
        );
        let context = self.contexts.get_mut(&id).expect("context");
        context.active = top;
        context.name_draft = None;
        context.opacity_draft = None;
    }

    fn clear_drafts(&mut self) {
        self.context_mut().name_draft = None;
        self.context_mut().opacity_draft = None;
    }

    fn select_layer(&mut self, id: LayerId) {
        if !self
            .session()
            .document()
            .layer_ids()
            .any(|layer| layer == id)
        {
            return;
        }
        if self.context().active != id {
            self.clear_drafts();
            self.cancel_gestures();
            self.context_mut().active = id;
            self.mark_chrome();
        }
    }

    fn select_tool(&mut self, tool: canvas::Tool) {
        if self.tool != tool {
            self.cancel_gestures();
        }
        self.tool = tool;
    }

    fn add_layer(&mut self) {
        let before: Vec<LayerId> = self.session().document().layer_ids().collect();
        self.clear_drafts();
        self.execute(Command::AddLayer);
        let Some(added) = self
            .session()
            .document()
            .layer_ids()
            .find(|id| !before.contains(id))
        else {
            return;
        };
        self.context_mut().active = added;
    }

    fn duplicate_layer(&mut self) {
        let source = self.context().active;
        let before: Vec<LayerId> = self.session().document().layer_ids().collect();
        self.clear_drafts();
        self.execute(Command::DuplicateLayer { id: source });
        let Some(added) = self
            .session()
            .document()
            .layer_ids()
            .find(|id| !before.contains(id))
        else {
            return;
        };
        self.context_mut().active = added;
    }

    fn delete_layer(&mut self) {
        let id = self.context().active;
        let ids: Vec<LayerId> = self.session().document().layer_ids().collect();
        let successor = ids.iter().position(|layer| *layer == id).and_then(|index| {
            ids.get(index + 1).copied().or_else(|| {
                index
                    .checked_sub(1)
                    .and_then(|below| ids.get(below).copied())
            })
        });
        self.clear_drafts();
        self.execute(Command::DeleteLayer { id });
        if self
            .session()
            .document()
            .layer_ids()
            .any(|layer| layer == id)
        {
            return;
        }
        if let Some(successor) = successor {
            self.context_mut().active = successor;
        }
    }

    fn rename_layer(&mut self, id: LayerId, name: String) {
        let Ok(current) = self.session().document().layer_name(id) else {
            return;
        };
        if name == current {
            self.clear_drafts();
            return;
        }
        self.clear_drafts();
        self.execute(Command::RenameLayer { id, name });
    }

    fn move_layer(&mut self, id: LayerId, delta: i32) {
        let ids: Vec<LayerId> = self.session().document().layer_ids().collect();
        let Some(index) = ids.iter().position(|layer| *layer == id) else {
            return;
        };
        let Ok(delta) = isize::try_from(delta) else {
            return;
        };
        let Some(target) = index.checked_add_signed(delta) else {
            return;
        };
        if target >= ids.len() {
            return;
        }
        let Ok(index) = u32::try_from(target) else {
            return;
        };
        self.execute(Command::MoveLayer { id, index });
    }

    fn set_layer_visible(&mut self, id: LayerId, visible: bool) {
        self.execute(Command::SetLayerVisibility { id, visible });
    }

    fn set_layer_opacity(&mut self, opacity: f32) {
        let id = self.context().active;
        self.execute(Command::SetLayerOpacity { id, opacity });
    }

    fn new_document(&mut self) {
        let (width, height) = if self.document_id.is_some() {
            let document = self.session().document();
            (document.width(), document.height())
        } else {
            (256, 256)
        };
        self.modal = Modal::NewDocument {
            width_text: width.to_string(),
            height_text: height.to_string(),
        };
        self.clear_focused_status();
    }

    fn create_document(&mut self) {
        let Modal::NewDocument {
            width_text,
            height_text,
        } = &self.modal
        else {
            return;
        };
        let (width, height) = match parse_size(width_text, height_text) {
            Ok(size) => size,
            Err(message) => {
                self.set_focused_status(message.to_string());
                return;
            }
        };
        match Document::new(width, height) {
            Ok(document) => self.install(document, UNTITLED.to_string(), false),
            Err(error) => self.set_focused_status(error.to_string()),
        }
    }

    fn open_resize(&mut self) {
        let Some(document) = self.document_id else {
            return;
        };
        if self.workspace_locked() {
            return;
        }
        let (width, height) = {
            let image = self.session().document();
            (image.width(), image.height())
        };
        self.modal = Modal::Resize {
            document,
            width_text: width.to_string(),
            height_text: height.to_string(),
        };
        self.clear_focused_status();
    }

    fn open_blur(&mut self) {
        let Some(document) = self.document_id else {
            return;
        };
        if self.workspace_locked() {
            return;
        }
        self.modal = Modal::Blur {
            document,
            radius_text: "1".to_string(),
        };
        self.clear_focused_status();
    }

    fn confirm_resize(&mut self) {
        let (document, parsed) = match &self.modal {
            Modal::Resize {
                document,
                width_text,
                height_text,
            } => (*document, parse_size(width_text, height_text)),
            _ => return,
        };
        match parsed {
            Ok((width, height)) => self.finish_edit(document, Command::Resize { width, height }),
            Err(message) => self.set_focused_status(message.to_string()),
        }
    }

    fn confirm_blur(&mut self) {
        let (document, parsed) = match &self.modal {
            Modal::Blur {
                document,
                radius_text,
            } => (*document, radius_text.trim().parse::<f32>()),
            _ => return,
        };
        match parsed {
            Ok(radius) => self.finish_edit(document, Command::GaussianBlur { radius }),
            Err(_) => self.set_focused_status("blur radius must be a number".to_string()),
        }
    }

    fn finish_edit(&mut self, document: DocumentId, command: Command) {
        if !self.studio.is_open(document) {
            self.modal = Modal::None;
            return;
        }
        self.execute_for(document, command);
        let clear = self
            .contexts
            .get(&document)
            .is_some_and(|context| context.status.is_empty());
        if clear {
            self.modal = Modal::None;
        }
    }

    fn cancel_resize_or_blur(&mut self) {
        self.modal = Modal::None;
        self.clear_focused_status();
    }

    fn open(&mut self) {
        self.file_task = Some(FileTask::Opening);
        self.platform.open_file(self.reply());
    }

    fn import_layer(&mut self) {
        let Some(document) = self.document_id else {
            return;
        };
        self.file_task = Some(FileTask::Importing { document });
        self.platform.import_png(self.reply());
    }

    fn save(&mut self, save_as: bool) {
        let Some(document) = self.document_id else {
            return;
        };
        match project_bytes(self.session().document()) {
            Ok(bytes) => {
                let revision = self.session().revision();
                let suggested_name = self.contexts[&document]
                    .project_name
                    .clone()
                    .unwrap_or_else(|| lascaux_name_for(&self.contexts[&document].export_name));
                self.file_task = Some(FileTask::Saving { document, revision });
                let save = if save_as {
                    ProjectSave::SaveAs {
                        document,
                        suggested_name,
                    }
                } else {
                    ProjectSave::Save {
                        document,
                        suggested_name,
                    }
                };
                self.platform.save_project(save, bytes, self.reply());
            }
            Err(error) => self.context_mut().status = error.to_string(),
        }
    }

    fn export(&mut self) {
        let Some(document) = self.document_id else {
            return;
        };
        match png_bytes(self.session().document()) {
            Ok(bytes) => {
                self.file_task = Some(FileTask::Exporting { document });
                self.platform
                    .export_png(self.context().export_name.clone(), bytes, self.reply());
            }
            Err(error) => self.context_mut().status = error.to_string(),
        }
    }

    fn reply(&self) -> Reply {
        Reply::new(self.sender.clone(), self.ctx.clone())
    }

    /// Handles answers from the platform until one of them opens a modal.
    fn receive_file_events(&mut self) {
        while matches!(self.modal, Modal::None) {
            let Ok(event) = self.events.try_recv() else {
                return;
            };
            self.file_event(event);
        }
    }

    fn file_event(&mut self, event: FileEvent) {
        let Some(task) = self.file_task.take() else {
            return;
        };
        match (task, event) {
            (FileTask::Opening, FileEvent::Opened { file_name, bytes }) => {
                self.open_bytes(file_name, &bytes);
            }
            (FileTask::Opening, FileEvent::Cancelled) => self.clear_focused_status(),
            (FileTask::Opening, FileEvent::Failed(message)) => self.set_focused_status(message),
            (FileTask::Importing { document }, FileEvent::Opened { file_name, bytes }) => {
                self.import_into(document, &file_name, &bytes);
            }
            (FileTask::Importing { document }, FileEvent::Cancelled) => {
                self.set_status(document, String::new());
            }
            (FileTask::Exporting { document }, FileEvent::Exported { file_name }) => {
                self.note_export(document, file_name);
            }
            (FileTask::Saving { document, revision }, FileEvent::ProjectSaved { file_name }) => {
                self.note_save(document, revision, file_name);
            }
            (
                FileTask::Importing { document } | FileTask::Exporting { document },
                FileEvent::DownloadStarted { file_name },
            )
            | (FileTask::Saving { document, .. }, FileEvent::DownloadStarted { file_name }) => {
                self.set_status(
                    document,
                    format!(
                        "{file_name} was downloaded. The document stays unsaved until that file is kept."
                    ),
                );
            }
            (
                FileTask::Importing { document } | FileTask::Exporting { document },
                FileEvent::Failed(message),
            )
            | (FileTask::Saving { document, .. }, FileEvent::Failed(message)) => {
                self.set_status(document, message);
            }
            (FileTask::ExportingStudio, FileEvent::Exported { .. }) => {
                self.set_focused_status("Saved a studio backup.".to_string());
            }
            (FileTask::ExportingStudio, FileEvent::DownloadStarted { file_name }) => {
                self.set_focused_status(format!(
                    "{file_name} was downloaded. The studio in this browser is unchanged."
                ));
            }
            (FileTask::ExportingStudio, FileEvent::Cancelled) => self.clear_focused_status(),
            (FileTask::ExportingStudio, FileEvent::Failed(message)) => {
                self.set_focused_status(message);
            }
            (FileTask::RestoringStudio, FileEvent::Opened { bytes, .. }) => {
                self.restore_backup(&bytes);
            }
            (FileTask::RestoringStudio, FileEvent::Cancelled) => self.clear_focused_status(),
            (FileTask::RestoringStudio, FileEvent::Failed(message)) => {
                self.set_focused_status(message);
            }
            _ => {}
        }
    }

    fn backup_studio(&mut self) {
        if self.file_task.is_some() {
            return;
        }
        // A portable file needs every pixel, including ones the live store already has.
        let was_sent = self
            .art_cache
            .as_ref()
            .is_some_and(|cache| cache.pixels_are_stored());
        if let Some(cache) = self.art_cache.as_mut() {
            cache.resend();
        }
        let encoded = match self.encode_studio() {
            Ok(encoded) => encoded,
            Err(message) => {
                self.set_focused_status(message);
                return;
            }
        };
        if was_sent && let Some(cache) = self.art_cache.as_mut() {
            cache.mark_sent();
        }
        let image = StudioImage {
            manifest: encoded.manifest,
            blobs: encoded.blobs,
        };
        match to_portable(&image) {
            Ok(bytes) => {
                self.file_task = Some(FileTask::ExportingStudio);
                self.platform
                    .save_backup("studio.lascaux-studio".to_string(), bytes, self.reply());
            }
            Err(error) => self.set_focused_status(error.to_string()),
        }
    }

    fn restore_studio_file(&mut self) {
        if self.file_task.is_some() {
            return;
        }
        self.file_task = Some(FileTask::RestoringStudio);
        self.platform.open_backup(self.reply());
    }

    fn restore_backup(&mut self, bytes: &[u8]) {
        let image = match from_portable(bytes) {
            Ok(image) => image,
            Err(error) => {
                self.set_focused_status(format!("could not restore the studio: {error}"));
                return;
            }
        };
        match restore_studio(&image) {
            Ok(restored) => {
                self.pending_restore = Some(restored);
                self.restore_when_stored = false;
                self.modal = Modal::ConfirmRestore;
            }
            Err(error) => {
                self.set_focused_status(format!("could not restore the studio: {error}"));
            }
        }
    }

    fn confirm_restore(&mut self) {
        if self.pending_restore.is_none() || self.restore_when_stored {
            return;
        }
        if self.platform.stores_studio() && self.studio_at_risk() {
            if self.platform.studio_write_is_async() {
                self.restore_when_stored = true;
                if self.writing.is_none() {
                    self.debounce = Instant::now().checked_sub(PERSIST_DELAY);
                }
                return;
            }
            if let Err(error) = self.flush_studio() {
                self.set_focused_status(format!(
                    "The current studio was not stored ({error}). The backup was not restored."
                ));
                return;
            }
        }
        self.complete_restore();
    }

    fn complete_restore(&mut self) {
        self.restore_when_stored = false;
        let Some(restored) = self.pending_restore.take() else {
            return;
        };
        self.modal = Modal::None;
        self.cancel_gestures();
        self.retire_runtime();
        self.apply_restored(restored, false);
        self.mark_art();
        if !self.platform.stores_studio() {
            self.set_focused_status(
                "Restored the studio backup. Save to choose a file for each painting.".to_string(),
            );
            return;
        }
        match self.flush_studio() {
            Ok(()) => self.set_focused_status(
                "Restored the studio backup. Save to choose a file for each painting.".to_string(),
            ),
            Err(error) => self.set_focused_status(format!(
                "The backup is open, but it could not be stored ({error})."
            )),
        }
    }

    fn cancel_restore(&mut self) {
        self.pending_restore = None;
        self.restore_when_stored = false;
        self.modal = Modal::None;
        self.clear_focused_status();
    }

    fn set_status(&mut self, id: DocumentId, status: String) {
        self.set_context_status(id, status);
    }

    fn note_export(&mut self, id: DocumentId, file_name: String) {
        let Some(context) = self.context_for_mut(id) else {
            return;
        };
        context.export_name = file_name.clone();
        if context.project_name.is_none() {
            context.file_name = file_name;
        }
    }

    fn note_save(&mut self, id: DocumentId, revision: Revision, file_name: String) {
        let current = self.studio.session(id).map(|session| session.revision());
        let Some(context) = self.context_for_mut(id) else {
            return;
        };
        context.status = if current == Ok(revision) {
            String::new()
        } else {
            format!("saved {file_name}. Newer edits are still unsaved.")
        };
        if context.export_name == UNTITLED {
            context.export_name = png_name_for(&file_name);
        }
        context.project_name = Some(file_name.clone());
        context.file_name = file_name;
        context.saved = revision;
        self.mark_chrome();
    }

    fn import_into(&mut self, id: DocumentId, file_name: &str, bytes: &[u8]) {
        if !self.studio.is_open(id) {
            return;
        }
        let (width, height, pixels) = match raster_from_png(bytes) {
            Ok(decoded) => decoded,
            Err(error) => {
                self.set_status(id, format!("could not import {file_name}: {error}"));
                return;
            }
        };
        let layer_count = self
            .studio
            .session(id)
            .expect("the targeted document is open")
            .document()
            .layer_ids()
            .count();
        let name = imported_layer_name(file_name, layer_count);
        let above = self
            .contexts
            .get(&id)
            .expect("an open document keeps its context")
            .active;
        let before: Vec<LayerId> = self
            .studio
            .session(id)
            .expect("the targeted document is open")
            .document()
            .layer_ids()
            .collect();
        let pixels = pixels
            .into_iter()
            .map(|pixel| [pixel.r, pixel.g, pixel.b, pixel.a])
            .collect();
        let command = Command::InsertRasterLayer {
            above,
            x: 0,
            y: 0,
            width,
            height,
            pixels,
            name,
            opacity: 1.0,
        };
        if self.document_id == Some(id) {
            self.clear_drafts();
        }
        if let Err(error) = self.studio.execute(id, command) {
            self.set_status(id, error.to_string());
            return;
        }
        let Some(added) = self
            .studio
            .session(id)
            .expect("the targeted document is open")
            .document()
            .layer_ids()
            .find(|layer| !before.contains(layer))
        else {
            return;
        };
        if let Some(context) = self.contexts.get_mut(&id) {
            context.active = added;
            context.status.clear();
        }
    }

    fn open_bytes(&mut self, file_name: String, bytes: &[u8]) {
        if is_png(bytes) {
            match document_from_png(bytes) {
                Ok(document) => self.install(document, file_name, false),
                Err(error) => {
                    self.set_focused_status(format!("could not open {file_name}: {error}"))
                }
            }
            return;
        }
        if is_zip(bytes) || has_extension(&file_name, "lascaux") {
            match document_from_project(bytes) {
                Ok(document) => self.install(document, file_name, true),
                Err(error) => {
                    self.set_focused_status(format!("could not open {file_name}: {error}"))
                }
            }
            return;
        }
        match document_from_png(bytes) {
            Ok(document) => self.install(document, file_name, false),
            Err(error) => self.set_focused_status(format!("could not open {file_name}: {error}")),
        }
    }

    /// Adds `document` and shows it. Other open documents stay open.
    fn install(&mut self, document: Document, file_name: String, project: bool) {
        self.cancel_gestures();
        let id = self.studio.open(document);
        let session = self.studio.session(id).expect("the new document is open");
        let saved = session.revision();
        let active = top_layer(session.document());
        let (project_name, export_name) = if project {
            (Some(file_name.clone()), png_name_for(&file_name))
        } else {
            (None, file_name.clone())
        };
        self.contexts.insert(
            id,
            DocumentContext {
                file_name,
                export_name,
                project_name,
                saved,
                status: String::new(),
                active,
                name_draft: None,
                opacity_draft: None,
            },
        );
        self.attach_view(id);
        self.modal = Modal::None;
        self.platform.bind_opened_project(id, project);
        self.mark_art();
    }

    fn attach_view(&mut self, id: DocumentId) {
        let opened = self.world.open_view(id);
        let mut canvas = Canvas::new();
        canvas.fit();
        self.views.insert(opened.view, canvas);
        self.sync_focus();
    }

    pub(crate) fn switch_to(&mut self, id: DocumentId) {
        if !self.studio.is_open(id) || self.workspace_locked() {
            return;
        }
        if self.document_id == Some(id) {
            if let Some(object) = self.world.artwork_for(id) {
                let _ = self.world.focus(object);
            }
            return;
        }
        // A dialog belongs to the document on screen. Leave it there.
        if let Some(object) = self.world.artwork_for(id) {
            let _ = self.world.set_visible(object, true);
            self.focus_object(object);
            return;
        }
        self.attach_view(id);
    }

    pub(crate) fn close_document(&mut self) {
        let Some(id) = self.document_id else {
            return;
        };
        if self.workspace_locked() {
            return;
        }
        if self.unsaved() {
            self.modal = Modal::ConfirmDiscard(Discard::CloseDocument(id));
        } else {
            self.close_document_id(id);
        }
    }

    fn close_document_id(&mut self, id: DocumentId) {
        if !self.studio.is_open(id) {
            return;
        }
        let released = self.release_generation_for(id);
        self.cancel_gestures();
        self.world.end_gesture();
        for view in self.world.close_document(id) {
            self.views.remove(&view);
        }
        self.studio.close(id).expect("the window document is open");
        self.contexts.remove(&id);
        self.platform.release_document(id);
        self.sync_focus();
        self.window_status.clear();
        if let Some(message) = released
            && self.document_id.is_none()
        {
            self.window_status = message;
        }
        self.mark_art();
    }

    /// A modal dialog owns the workspace until it closes.
    fn workspace_locked(&self) -> bool {
        !matches!(self.modal, Modal::None)
    }

    fn close_view(&mut self, view: ViewId) {
        if self.workspace_locked() {
            return;
        }
        self.cancel_gestures();
        self.world.end_gesture();
        if self.world.close_view(view).is_ok() {
            self.views.remove(&view);
        }
        self.sync_focus();
    }

    fn focus_object(&mut self, id: ObjectId) {
        if self.workspace_locked() {
            return;
        }
        let _ = self.world.focus(id);
        self.sync_focus();
    }

    fn sync_focus(&mut self) {
        let next = self.world.focused_document();
        if self.document_id == next {
            return;
        }
        self.cancel_gestures();
        self.document_id = next;
        if let Some(id) = next {
            let _ = self.studio.switch(id);
        }
    }

    fn sync_presentation(&mut self) {
        let shown = self.world.shown_views();
        for (view, canvas) in &mut self.views {
            if !shown.contains(view) {
                canvas.release_presentation();
            }
        }
    }

    fn reset_layout(&mut self) {
        if self.workspace_locked() {
            return;
        }
        self.cancel_gestures();
        self.world.end_gesture();
        self.world.reset_layout();
        self.sync_focus();
    }

    fn restore_tools(&mut self) {
        if self.workspace_locked() {
            return;
        }
        self.world.restore_tools();
    }

    fn focus_artwork(&mut self) {
        if self.workspace_locked() {
            return;
        }
        if self.world.focus_artwork().is_ok() {
            self.sync_focus();
        }
    }

    fn maximize_artwork(&mut self) {
        if self.workspace_locked() {
            return;
        }
        if self.world.maximize_artwork().is_ok() {
            self.sync_focus();
        }
    }

    fn document_title(&self, id: DocumentId) -> String {
        let context = self
            .contexts
            .get(&id)
            .expect("an open document keeps its name");
        let revision = self
            .studio
            .session(id)
            .expect("the document is open")
            .revision();
        let star = if revision != context.saved { "*" } else { "" };
        format!("{}{star}", context.file_name)
    }

    pub(crate) fn discard_prompt(&self) -> String {
        let Modal::ConfirmDiscard(discard) = &self.modal else {
            return "Discard unsaved changes?".to_string();
        };
        match discard {
            Discard::CloseDocument(id) => {
                let name = self
                    .contexts
                    .get(id)
                    .map(|context| context.file_name.as_str())
                    .unwrap_or("this document");
                format!("Discard unsaved changes to {name}?")
            }
            Discard::Close if self.platform.stores_studio() => {
                let reason = self
                    .persist_error
                    .as_deref()
                    .unwrap_or("the studio is not stored");
                match self.unsaved_names().as_slice() {
                    [] => format!("The studio could not be stored ({reason}). Quit anyway?"),
                    names => format!(
                        "The studio could not be stored ({reason}). Quitting drops unsaved files for {}.",
                        names.join(", ")
                    ),
                }
            }
            Discard::Close => match self.unsaved_names().as_slice() {
                [] => "Discard unsaved changes?".to_string(),
                [name] => format!("Discard unsaved changes to {name}?"),
                names => format!(
                    "Discard unsaved changes to {} documents ({})?",
                    names.len(),
                    names.join(", ")
                ),
            },
        }
    }

    fn confirm_discard(&mut self) {
        let Modal::ConfirmDiscard(discard) = replace(&mut self.modal, Modal::None) else {
            return;
        };
        match discard {
            Discard::CloseDocument(id) => self.close_document_id(id),
            Discard::Close => {
                self.close_confirmed = true;
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn close_modal(&mut self) {
        if matches!(self.modal, Modal::ConfirmRestore) {
            self.cancel_restore();
            return;
        }
        self.modal = Modal::None;
    }

    pub(crate) fn restore_prompt(&self) -> String {
        if self.restore_when_stored {
            "Storing the current studio. The backup replaces it when that store finishes."
                .to_string()
        } else {
            "Replace the open studio with this backup? The current studio is stored first. Save to choose a file for each painting."
                .to_string()
        }
    }

    /// Keeps the window open when leaving would drop a studio that is not stored.
    ///
    /// A stored studio comes back on the next launch, including documents that
    /// are still unsaved against their project files. A shell without studio
    /// storage still asks about those files.
    fn guard_close(&mut self, ctx: &egui::Context) {
        let close_requested = ctx.input(|input| input.viewport().close_requested());
        if !close_requested || self.close_confirmed {
            return;
        }
        if self.platform.stores_studio() {
            if self.studio_at_risk() {
                match self.flush_studio() {
                    Ok(()) => {}
                    Err(error) => {
                        self.persist_error = Some(error);
                        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                        self.modal = Modal::ConfirmDiscard(Discard::Close);
                    }
                }
            }
        } else if self.any_unsaved() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.modal = Modal::ConfirmDiscard(Discard::Close);
        }
    }

    fn show(&mut self, ui: &mut egui::Ui) {
        theme(ui.ctx());
        self.receive_file_events();
        self.receive_generation();
        self.refresh_generation_preview();
        self.poll_persist();
        egui::Panel::top("menu").show(ui, |ui| menu::show(self, ui));
        if let Some(action) = self.pressed_action(ui.ctx()) {
            self.perform(action);
        }
        let canvas_frame =
            egui::Frame::central_panel(ui.style()).fill(egui::Color32::from_gray(24));
        egui::CentralPanel::default()
            .frame(canvas_frame)
            .show(ui, |ui| space::show(self, ui));
        dialogs::show(self, ui.ctx());
        generate::show(self, ui.ctx());
        self.commit_held_generation();
        self.refresh_generation_preview();
        self.observe_studio();
        // After this frame's layout, so a quit stores the frames the user saw.
        self.guard_close(ui.ctx());
        self.schedule_persist(ui.ctx());
        if self.platform.stores_studio() {
            self.platform.set_unsaved(self.studio_at_risk());
        } else {
            self.platform.set_unsaved(self.any_unsaved());
        }
    }

    fn pressed_action(&self, ctx: &egui::Context) -> Option<shortcuts::Action> {
        if !matches!(self.modal, Modal::None) || ctx.any_popup_open() {
            return None;
        }
        shortcuts::pressed(ctx)
    }

    fn perform(&mut self, action: shortcuts::Action) {
        match action {
            shortcuts::Action::NewDocument if self.file_menu_enabled() => self.new_document(),
            shortcuts::Action::Open if self.file_menu_enabled() => self.open(),
            shortcuts::Action::Save if self.file_menu_enabled() => self.save(false),
            shortcuts::Action::SaveAs if self.file_menu_enabled() => self.save(true),
            shortcuts::Action::NewDocument
            | shortcuts::Action::Open
            | shortcuts::Action::Save
            | shortcuts::Action::SaveAs => {}
            shortcuts::Action::Undo => self.undo(),
            shortcuts::Action::Redo => self.redo(),
            shortcuts::Action::FitOnScreen if self.document_id.is_some() => self.view_mut().fit(),
            shortcuts::Action::FitOnScreen => {}
            shortcuts::Action::ActualSize => self.show_actual_size(),
            shortcuts::Action::SelectTool(tool) => self.select_tool(tool),
            shortcuts::Action::SelectAll => self.select_all(),
            shortcuts::Action::Deselect => self.deselect(),
            shortcuts::Action::InvertSelection => self.invert_selection(),
        }
    }
}

fn theme(ctx: &egui::Context) {
    ctx.set_visuals(egui::Visuals::dark());
    ctx.global_style_mut(|style| {
        style.visuals.panel_fill = egui::Color32::from_gray(32);
        style.spacing.item_spacing = egui::vec2(6.0, 4.0);
        style.spacing.button_padding = egui::vec2(6.0, 2.0);
    });
    // Ctrl/Cmd+0 fits the document. egui would otherwise reset the UI scale.
    ctx.options_mut(|options| options.zoom_with_keyboard = false);
}

impl eframe::App for LascauxApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

/// Parses two size fields, or returns the message to show.
fn parse_size(width: &str, height: &str) -> Result<(u32, u32), &'static str> {
    match (width.trim().parse(), height.trim().parse()) {
        (Ok(width), Ok(height)) => Ok((width, height)),
        _ => Err("width and height must be whole numbers"),
    }
}

/// Opens the desktop window and runs until it closes.
#[cfg(not(target_arch = "wasm32"))]
pub fn run(platform: Box<dyn Platform>) -> eframe::Result {
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Lascaux")
            .with_inner_size(egui::vec2(960.0, 640.0)),
        centered: true,
        ..Default::default()
    };
    eframe::run_native("lascaux", native_options, app_creator(platform))
}

#[cfg(target_arch = "wasm32")]
pub use eframe::WebRunner;

/// Runs the editor on a browser canvas.
///
/// The caller keeps `runner` alive while the editor runs.
#[cfg(target_arch = "wasm32")]
pub async fn run_web(
    runner: &WebRunner,
    canvas: eframe::web_sys::HtmlCanvasElement,
    platform: Box<dyn Platform>,
) -> Result<(), eframe::wasm_bindgen::JsValue> {
    runner
        .start(canvas, eframe::WebOptions::default(), app_creator(platform))
        .await
}

fn app_creator(platform: Box<dyn Platform>) -> eframe::AppCreator<'static> {
    Box::new(|creation| {
        Ok(Box::new(LascauxApp::new(
            platform,
            creation.egui_ctx.clone(),
        )))
    })
}

fn top_layer(document: &Document) -> LayerId {
    document.layer_ids().last().expect("a document has a layer")
}

fn tool_name(tool: canvas::Tool) -> &'static str {
    match tool {
        canvas::Tool::Hand => "hand",
        canvas::Tool::Zoom => "zoom",
        canvas::Tool::Brush => "brush",
        canvas::Tool::Eraser => "eraser",
        canvas::Tool::Marquee => "marquee",
        canvas::Tool::Lasso => "lasso",
    }
}

fn tool_from(name: &str) -> Option<canvas::Tool> {
    Some(match name {
        "hand" => canvas::Tool::Hand,
        "zoom" => canvas::Tool::Zoom,
        "brush" => canvas::Tool::Brush,
        "eraser" => canvas::Tool::Eraser,
        "marquee" => canvas::Tool::Marquee,
        "lasso" => canvas::Tool::Lasso,
        _ => return None,
    })
}

fn mode_from(name: &str) -> SelectionMode {
    match name {
        "add" => SelectionMode::Add,
        "subtract" => SelectionMode::Subtract,
        "intersect" => SelectionMode::Intersect,
        _ => SelectionMode::Replace,
    }
}

fn startup_document() -> Document {
    let mut document = Document::new(4, 4).expect("4 by 4 canvas");
    let id = document.layer_ids().next().expect("one layer");
    for (x, y, pixel) in [
        (
            0,
            0,
            Rgba {
                r: 220,
                g: 48,
                b: 32,
                a: 255,
            },
        ),
        (
            1,
            0,
            Rgba {
                r: 240,
                g: 180,
                b: 32,
                a: 255,
            },
        ),
        (
            0,
            1,
            Rgba {
                r: 32,
                g: 96,
                b: 210,
                a: 255,
            },
        ),
    ] {
        document
            .set_pixel(id, x, y, pixel)
            .expect("pixel inside canvas");
    }
    document
}

fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
}

fn is_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
        || bytes.starts_with(b"PK\x05\x06")
        || bytes.starts_with(b"PK\x07\x08")
}

fn png_name_for(project_name: &str) -> String {
    let stem = strip_extension(project_name, "lascaux");
    if stem.is_empty() {
        UNTITLED.to_string()
    } else {
        format!("{stem}.png")
    }
}

fn lascaux_name_for(export_name: &str) -> String {
    let stem = strip_extension(export_name, "png");
    if stem.is_empty() {
        "untitled.lascaux".to_string()
    } else {
        format!("{stem}.lascaux")
    }
}

fn imported_layer_name(file_name: &str, layer_count: usize) -> String {
    let stem = std::path::Path::new(file_name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("");
    let stem = strip_png_suffix(stem);
    if stem.is_empty() {
        format!("Layer {}", layer_count + 1)
    } else {
        stem.to_string()
    }
}

fn strip_png_suffix(stem: &str) -> &str {
    let Some(bare) = stem.len().checked_sub(4) else {
        return stem;
    };
    if stem.as_bytes()[bare..].eq_ignore_ascii_case(b".png") {
        &stem[..bare]
    } else {
        stem
    }
}

fn strip_extension<'a>(name: &'a str, extension: &str) -> &'a str {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return name;
    };
    if ext.eq_ignore_ascii_case(extension) && !stem.is_empty() {
        stem
    } else {
        name
    }
}

fn has_extension(name: &str, extension: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case(extension))
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use lascaux_engine::{
        Command, Document, DocumentError, EngineError, LayerId, PaintError, PngError, Rgba,
        Selection, SelectionMode, Session, StrokeTool, document_from_png, document_from_project,
        png_bytes, project_bytes,
    };

    use super::canvas::{Screen, Tool, View, Viewport};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use super::{
        Discard, FileEvent, GenerationReply, GenerationRequest, LascauxApp, Modal, Platform,
        ProjectSave, Reply,
    };

    enum Request {
        Open(Reply),
        Import(Reply),
        Export {
            file_name: String,
            bytes: Vec<u8>,
            reply: Reply,
        },
        Save {
            save: ProjectSave,
            bytes: Vec<u8>,
            reply: Reply,
        },
        Generate {
            request: GenerationRequest,
            reply: GenerationReply,
        },
    }

    /// Records each request so the test can answer its reply.
    #[derive(Clone, Default)]
    struct FakePlatform {
        requests: Rc<RefCell<Vec<Request>>>,
        unsaved: Rc<Cell<bool>>,
        bind_count: Rc<Cell<u32>>,
        /// When set, the shell reports that generation is unavailable.
        generation_blocked: Rc<Cell<bool>>,
        /// Empty uses one test provider that accepts a prompt and a reference.
        providers: Rc<RefCell<Vec<lascaux_generate::ProviderListing>>>,
        last_route: Rc<RefCell<(String, String)>>,
    }

    impl Platform for FakePlatform {
        fn open_file(&self, reply: Reply) {
            self.requests.borrow_mut().push(Request::Open(reply));
        }

        fn import_png(&self, reply: Reply) {
            self.requests.borrow_mut().push(Request::Import(reply));
        }

        fn export_png(&self, file_name: String, bytes: Vec<u8>, reply: Reply) {
            self.requests.borrow_mut().push(Request::Export {
                file_name,
                bytes,
                reply,
            });
        }

        fn save_project(&self, save: ProjectSave, bytes: Vec<u8>, reply: Reply) {
            self.requests
                .borrow_mut()
                .push(Request::Save { save, bytes, reply });
        }

        fn bind_opened_project(&self, _document: super::DocumentId, _bound: bool) {
            self.bind_count.set(self.bind_count.get() + 1);
        }

        fn set_unsaved(&self, unsaved: bool) {
            self.unsaved.set(unsaved);
        }

        fn generation_providers(&self) -> Vec<lascaux_generate::ProviderListing> {
            let mut providers = self.providers.borrow().clone();
            if providers.is_empty() {
                providers = default_test_providers();
            }
            if self.generation_blocked.get() {
                for provider in &mut providers {
                    provider.unavailable =
                        Some("Image generation is not available in this build.".to_string());
                }
            }
            providers
        }

        fn start_generation(
            &self,
            provider_id: String,
            model_id: String,
            request: GenerationRequest,
            _cancel: Arc<AtomicBool>,
            reply: GenerationReply,
        ) {
            *self.last_route.borrow_mut() = (provider_id.clone(), model_id.clone());
            self.requests
                .borrow_mut()
                .push(Request::Generate { request, reply });
        }
    }

    impl FakePlatform {
        fn take_open(&self) -> Reply {
            match self.requests.borrow_mut().pop() {
                Some(Request::Open(reply)) => reply,
                _ => panic!("expected an open request"),
            }
        }

        fn take_import(&self) -> Reply {
            match self.requests.borrow_mut().pop() {
                Some(Request::Import(reply)) => reply,
                _ => panic!("expected an import request"),
            }
        }

        fn binds(&self) -> u32 {
            self.bind_count.get()
        }

        fn take_generation(&self) -> (GenerationRequest, GenerationReply) {
            let mut requests = self.requests.borrow_mut();
            let index = requests
                .iter()
                .rposition(|request| matches!(request, Request::Generate { .. }))
                .expect("expected a generation request");
            match requests.remove(index) {
                Request::Generate { request, reply } => (request, reply),
                _ => unreachable!(),
            }
        }

        fn generation_route(&self) -> (String, String) {
            self.last_route.borrow().clone()
        }

        fn generation_count(&self) -> usize {
            self.requests
                .borrow()
                .iter()
                .filter(|request| matches!(request, Request::Generate { .. }))
                .count()
        }

        fn take_save(&self) -> (ProjectSave, Vec<u8>) {
            match self.requests.borrow_mut().pop() {
                Some(Request::Save { save, bytes, .. }) => (save, bytes),
                _ => panic!("expected a save request"),
            }
        }

        fn take_export(&self) -> (String, Vec<u8>, Reply) {
            match self.requests.borrow_mut().pop() {
                Some(Request::Export {
                    file_name,
                    bytes,
                    reply,
                }) => (file_name, bytes, reply),
                _ => panic!("expected an export request"),
            }
        }
    }

    fn default_test_providers() -> Vec<lascaux_generate::ProviderListing> {
        use lascaux_generate::{ModelCapabilities, ModelDescriptor, ProviderListing};

        vec![ProviderListing {
            id: "test".to_string(),
            name: "Test".to_string(),
            unavailable: None,
            models: vec![ModelDescriptor {
                id: "test-image".to_string(),
                name: "Test Image".to_string(),
                capabilities: ModelCapabilities {
                    text_to_image: true,
                    image_to_image: true,
                    max_reference_images: 1,
                },
            }],
        }]
    }

    fn app() -> (LascauxApp, FakePlatform) {
        let platform = FakePlatform::default();
        let app = LascauxApp::new(Box::new(platform.clone()), egui::Context::default());
        (app, platform)
    }

    fn canvas_size(app: &LascauxApp) -> (u32, u32) {
        let document = app.session().document();
        (document.width(), document.height())
    }

    /// Size and composited RGBA bytes.
    fn snapshot(document: &Document) -> (u32, u32, Vec<u8>) {
        (
            document.width(),
            document.height(),
            document.composite_rgba8(),
        )
    }

    fn current(app: &LascauxApp) -> (u32, u32, Vec<u8>) {
        snapshot(app.session().document())
    }

    fn photo() -> Document {
        let mut document = Document::new(3, 2).unwrap();
        let id = document.layer_ids().next().unwrap();
        for (index, (x, y)) in [(0, 0), (1, 0), (2, 0), (0, 1), (1, 1), (2, 1)]
            .into_iter()
            .enumerate()
        {
            let step = u8::try_from(index).unwrap() * 40;
            let pixel = Rgba {
                r: step,
                g: 255 - step,
                b: 90,
                a: 255,
            };
            document.set_pixel(id, x, y, pixel).unwrap();
        }
        document
    }

    fn photo_png() -> Vec<u8> {
        png_bytes(&photo()).unwrap()
    }

    fn opened(file_name: &str, bytes: Vec<u8>) -> FileEvent {
        FileEvent::Opened {
            file_name: file_name.to_string(),
            bytes,
        }
    }

    /// Chooses Open, answers the request with `event`, and handles the answer.
    fn open_with(app: &mut LascauxApp, platform: &FakePlatform, event: FileEvent) {
        app.open();
        platform.take_open().send(event);
        app.receive_file_events();
    }

    fn set_new_size(app: &mut LascauxApp, width: &str, height: &str) {
        let Modal::NewDocument {
            width_text,
            height_text,
        } = &mut app.modal
        else {
            panic!("expected the New dialog");
        };
        *width_text = width.to_string();
        *height_text = height.to_string();
    }

    fn set_resize_size(app: &mut LascauxApp, width: &str, height: &str) {
        let Modal::Resize {
            width_text,
            height_text,
            ..
        } = &mut app.modal
        else {
            panic!("expected the Resize dialog");
        };
        *width_text = width.to_string();
        *height_text = height.to_string();
    }

    fn set_blur_radius(app: &mut LascauxApp, radius: &str) {
        let Modal::Blur { radius_text, .. } = &mut app.modal else {
            panic!("expected the Blur dialog");
        };
        *radius_text = radius.to_string();
    }

    struct Frame {
        uploads: Vec<egui::ColorImage>,
        commands: Vec<egui::ViewportCommand>,
    }

    fn frame_with(app: &mut LascauxApp, input: egui::RawInput) -> Frame {
        frame_at(app, input, egui::vec2(960.0, 640.0))
    }

    fn frame_at(app: &mut LascauxApp, mut input: egui::RawInput, size: egui::Vec2) -> Frame {
        input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
        let ctx = app.ctx.clone();
        let mut output = ctx.run_ui(input, |ui| app.show(ui));
        let document_texture = focused_texture(app);
        let uploads = output
            .textures_delta
            .set
            .drain()
            .filter(|(id, _)| Some(*id) == document_texture)
            .flat_map(|(_, deltas)| deltas)
            .map(|delta| {
                let egui::ImageData::Color(image) = delta.image;
                (*image).clone()
            })
            .collect();
        let commands = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|viewport| viewport.commands.clone())
            .unwrap_or_default();
        output.drop_without_applying_deltas();
        Frame { uploads, commands }
    }

    /// egui paints "First use" / "Second use" when two scroll areas share an id.
    #[test]
    fn floating_panels_do_not_reuse_one_scroll_id() {
        let (mut app, _) = app();
        app.ctx
            .options_mut(|options| options.warn_on_id_clash = true);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(960.0, 640.0),
            )),
            ..Default::default()
        };
        let ctx = app.ctx.clone();
        let output = ctx.run_ui(input, |ui| app.show(ui));
        let painted = painted_text(&output);
        let clash = painted.contains("use of ScrollArea ID");
        output.drop_without_applying_deltas();
        assert!(!clash, "{painted}");
    }

    fn painted_text(output: &egui::FullOutput) -> String {
        let mut text = String::new();
        for clipped in &output.shapes {
            append_shape_text(&clipped.shape, &mut text);
        }
        text
    }

    fn append_shape_text(shape: &egui::Shape, text: &mut String) {
        match shape {
            egui::Shape::Text(text_shape) => {
                text.push_str(text_shape.galley.text());
                text.push('\n');
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    append_shape_text(shape, text);
                }
            }
            _ => {}
        }
    }

    fn focused_texture(app: &LascauxApp) -> Option<egui::TextureId> {
        let view = app.world.focused_view()?;
        app.views.get(&view)?.document_texture()
    }

    fn frame_uploads(app: &mut LascauxApp) -> Vec<egui::ColorImage> {
        frame_with(app, egui::RawInput::default()).uploads
    }

    fn frame_deltas(
        app: &mut LascauxApp,
        events: Vec<egui::Event>,
    ) -> Vec<(Option<[usize; 2]>, egui::ColorImage)> {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let ctx = app.ctx.clone();
        let mut output = ctx.run_ui(input, |ui| app.show(ui));
        let document_texture = focused_texture(app);
        let deltas = output
            .textures_delta
            .set
            .drain()
            .filter(|(id, _)| Some(*id) == document_texture)
            .flat_map(|(_, deltas)| deltas)
            .map(|delta| {
                let egui::ImageData::Color(image) = delta.image;
                (delta.pos, (*image).clone())
            })
            .collect();
        output.drop_without_applying_deltas();
        deltas
    }

    fn fold_delta(
        image: &mut [u8],
        canvas_width: usize,
        pos: Option<[usize; 2]>,
        upload: &egui::ColorImage,
    ) {
        let [x, y] = pos.unwrap_or([0, 0]);
        if pos.is_none() {
            for (dst, pixel) in image.as_chunks_mut::<4>().0.iter_mut().zip(upload.pixels()) {
                *dst = pixel.to_array();
            }
            return;
        }
        for row in 0..upload.height() {
            for col in 0..upload.width() {
                let dst = ((y + row) * canvas_width + x + col) * 4;
                image[dst..dst + 4]
                    .copy_from_slice(&upload.pixels()[row * upload.width() + col].to_array());
            }
        }
    }

    fn close_requested_frame(app: &mut LascauxApp) -> Frame {
        let info = egui::ViewportInfo {
            events: vec![egui::ViewportEvent::Close],
            ..Default::default()
        };
        let input = egui::RawInput {
            viewports: std::iter::once((egui::ViewportId::ROOT, info)).collect(),
            ..Default::default()
        };
        frame_with(app, input)
    }

    fn document_pixels(document: &Document) -> egui::ColorImage {
        let size = [document.width() as usize, document.height() as usize];
        egui::ColorImage::from_rgba_unmultiplied(size, &document.composite_rgba8())
    }

    fn placed_app() -> (LascauxApp, FakePlatform) {
        let (mut app, platform) = app();
        app.install(
            Document::new(300, 200).unwrap(),
            "wide.png".to_string(),
            false,
        );
        frame_uploads(&mut app);
        (app, platform)
    }

    fn placement(app: &LascauxApp) -> (View, Screen) {
        let width = app.session().document().width();
        let height = app.session().document().height();
        let canvas = app.view();
        let view = canvas.view(width, height).unwrap();
        (view, canvas.screen().unwrap())
    }

    fn document_point(app: &LascauxApp, pos: egui::Pos2) -> egui::Pos2 {
        let (view, screen) = placement(app);
        view.screen_to_document(screen).mul_pos(pos)
    }

    fn assert_near(actual: egui::Pos2, expected: egui::Pos2) {
        assert!(
            (actual - expected).length() < 1e-3,
            "({}, {}) != ({}, {})",
            actual.x,
            actual.y,
            expected.x,
            expected.y
        );
    }

    fn send(app: &mut LascauxApp, events: Vec<egui::Event>) -> Vec<egui::ColorImage> {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        frame_with(app, input).uploads
    }

    fn wheel(delta: egui::Vec2) -> egui::Event {
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn press(app: &mut LascauxApp, key: egui::Key, modifiers: egui::Modifiers) {
        send(
            app,
            vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
        );
    }

    fn space(pressed: bool) -> egui::Event {
        egui::Event::Key {
            key: egui::Key::Space,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn drag(
        app: &mut LascauxApp,
        from: egui::Pos2,
        to: egui::Pos2,
        hold_space: bool,
    ) -> Vec<egui::ColorImage> {
        let mut start = vec![egui::Event::PointerMoved(from)];
        if hold_space {
            start.push(space(true));
        }
        let mut uploads = send(app, start);
        uploads.extend(send(app, vec![button(from, true)]));
        for step in 1..=20 {
            let pos = from + (to - from) * (step as f32 / 20.0);
            uploads.extend(send(app, vec![egui::Event::PointerMoved(pos)]));
        }
        uploads.extend(send(app, vec![button(to, false)]));
        if hold_space {
            uploads.extend(send(app, vec![space(false)]));
        }
        uploads
    }

    fn click(
        app: &mut LascauxApp,
        pos: egui::Pos2,
        modifiers: egui::Modifiers,
    ) -> Vec<egui::ColorImage> {
        let mut uploads = send(
            app,
            vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::PointerMoved(pos),
            ],
        );
        uploads.extend(send(app, vec![button(pos, true)]));
        uploads.extend(send(app, vec![button(pos, false)]));
        uploads.extend(send(
            app,
            vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)],
        ));
        uploads
    }

    fn pinch(app: &mut LascauxApp, pos: egui::Pos2, factor: f32) -> Vec<egui::ColorImage> {
        send(
            app,
            vec![egui::Event::PointerMoved(pos), egui::Event::Zoom(factor)],
        )
    }

    #[test]
    fn open_rotate_undo_blur_export_matches_the_same_session_steps() {
        let (mut app, platform) = app();
        let input = photo_png();
        open_with(&mut app, &platform, opened("photo.png", input.clone()));
        assert_eq!(current(&app), snapshot(&photo()));

        app.rotate();
        frame_uploads(&mut app);
        assert!(platform.unsaved.get());
        app.undo();
        app.open_blur();
        set_blur_radius(&mut app, "1.5");
        app.confirm_blur();
        app.export();
        let (file_name, exported, reply) = platform.take_export();
        assert_eq!(file_name, "photo.png");
        reply.send(FileEvent::Exported {
            file_name: "photo-blur.png".to_string(),
        });
        app.receive_file_events();

        let mut expected = Session::new(document_from_png(&input).unwrap());
        for command in [
            Command::Rotate { degrees: 90.0 },
            Command::Undo,
            Command::GaussianBlur { radius: 1.5 },
        ] {
            expected.execute(command).unwrap();
        }
        assert_eq!(
            snapshot(&document_from_png(&exported).unwrap()),
            snapshot(expected.document())
        );
        assert_ne!(snapshot(expected.document()), snapshot(&photo()));
        assert!(app.unsaved());
        assert_eq!(app.file_name(), "photo-blur.png");
        assert!(app.status().is_empty());
        frame_uploads(&mut app);
        assert!(platform.unsaved.get());
    }

    #[test]
    fn opening_resets_history() {
        let (mut app, platform) = app();
        app.rotate();
        app.rotate();
        app.undo();

        open_with(&mut app, &platform, opened("photo.png", photo_png()));
        app.confirm_discard();
        assert_eq!(current(&app), snapshot(&photo()));

        app.undo();
        assert_eq!(app.status(), EngineError::EmptyHistory.to_string());
        assert_eq!(current(&app), snapshot(&photo()));
        app.redo();
        assert_eq!(app.status(), EngineError::EmptyHistory.to_string());
        assert_eq!(current(&app), snapshot(&photo()));
    }

    #[test]
    fn open_adds_a_document_and_keeps_unsaved_edits() {
        let (mut app, platform) = app();
        app.rotate();
        let edited = current(&app);
        let original = app.document_id.unwrap();

        open_with(&mut app, &platform, opened("photo.png", photo_png()));
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(current(&app), snapshot(&photo()));
        assert_eq!(app.file_name(), "photo.png");
        assert!(!app.unsaved());
        assert!(app.studio.is_open(original));

        app.switch_to(original);
        assert_eq!(current(&app), edited);
        assert!(app.unsaved());
        assert_eq!(app.file_name(), "untitled.png");
        app.undo();
        assert_ne!(current(&app), edited);
    }

    #[test]
    fn undo_back_to_the_saved_revision_opens_without_asking() {
        let (mut app, platform) = app();
        app.rotate();
        app.undo();

        open_with(&mut app, &platform, opened("photo.png", photo_png()));
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(current(&app), snapshot(&photo()));
        assert_eq!(app.file_name(), "photo.png");
    }

    #[test]
    fn cancelled_or_dropped_open_changes_nothing() {
        let (mut app, platform) = app();
        let start = current(&app);
        app.rotate();
        let edited = current(&app);

        app.open();
        assert!(!app.file_menu_enabled());
        platform.take_open().send(FileEvent::Cancelled);
        app.receive_file_events();
        assert_eq!(current(&app), edited);
        assert!(app.status().is_empty());
        assert!(matches!(app.modal, Modal::None));
        assert!(app.file_menu_enabled());

        app.open();
        assert!(!app.file_menu_enabled());
        drop(platform.take_open());
        app.receive_file_events();
        assert_eq!(current(&app), edited);
        assert!(app.status().is_empty());
        assert!(matches!(app.modal, Modal::None));
        assert!(app.file_menu_enabled());

        app.undo();
        assert_eq!(current(&app), start);
    }

    #[test]
    fn failed_open_and_malformed_png_keep_document_and_history() {
        let (mut app, platform) = app();
        let start = current(&app);
        app.rotate();
        let edited = current(&app);

        let message = "could not read /photos/photo.png: permission denied";
        open_with(&mut app, &platform, FileEvent::Failed(message.to_string()));
        assert_eq!(app.status(), message);
        assert_eq!(current(&app), edited);
        assert!(app.file_menu_enabled());

        open_with(
            &mut app,
            &platform,
            opened("broken.png", b"not a png".to_vec()),
        );
        assert!(app.status().contains("broken.png"), "{}", app.status());
        assert!(
            app.status().contains(&PngError::MalformedBytes.to_string()),
            "{}",
            app.status()
        );
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(current(&app), edited);
        assert_eq!(app.file_name(), "untitled.png");

        app.undo();
        assert_eq!(current(&app), start);
    }

    #[test]
    fn new_document_checks_size_then_starts_blank_with_empty_history() {
        let (mut app, _platform) = app();
        app.open_resize();
        set_resize_size(&mut app, "6", "3");
        app.confirm_resize();
        let edited = current(&app);

        app.new_document();
        assert!(matches!(
            &app.modal,
            Modal::NewDocument { width_text, height_text } if width_text == "6" && height_text == "3"
        ));

        for (width, height) in [("0", "3"), ("many", "3"), ("9000", "9000")] {
            set_new_size(&mut app, width, height);
            app.create_document();
            assert!(!app.status().is_empty(), "{width} x {height}");
            assert!(matches!(app.modal, Modal::NewDocument { .. }));
            assert_eq!(current(&app), edited);
        }

        set_new_size(&mut app, "5", "2");
        app.create_document();
        app.confirm_discard();
        assert_eq!(current(&app), snapshot(&Document::new(5, 2).unwrap()));
        assert_eq!(app.file_name(), "untitled.png");
        assert!(app.status().is_empty());
        assert!(!app.unsaved());
        app.open_resize();
        assert!(matches!(
            &app.modal,
            Modal::Resize { width_text, height_text, .. } if width_text == "5" && height_text == "2"
        ));
        app.cancel_resize_or_blur();

        app.undo();
        assert_eq!(app.status(), EngineError::EmptyHistory.to_string());
        assert_eq!(current(&app), snapshot(&Document::new(5, 2).unwrap()));
    }

    #[test]
    fn failed_or_cancelled_export_leaves_the_document_unsaved() {
        let (mut app, platform) = app();
        app.rotate();

        app.export();
        let (_, _, reply) = platform.take_export();
        let message = "could not write /photos/out.png: disk full";
        reply.send(FileEvent::Failed(message.to_string()));
        app.receive_file_events();
        assert!(app.unsaved());
        assert_eq!(app.status(), message);
        assert_eq!(app.file_name(), "untitled.png");
        assert!(app.file_menu_enabled());

        app.export();
        drop(platform.take_export());
        app.receive_file_events();
        assert!(app.unsaved());
        assert!(app.file_menu_enabled());
    }

    #[test]
    fn export_never_marks_the_document_saved() {
        let (mut flat, platform) = app();
        flat.rotate();
        confirm_export(&mut flat, &platform, "flat.png");
        assert!(flat.unsaved());
        assert_eq!(flat.file_name(), "flat.png");
        flat.undo();
        assert!(!flat.unsaved());

        let (mut stacked, platform) = app();
        stacked.add_layer();
        confirm_export(&mut stacked, &platform, "artwork.png");
        assert!(stacked.unsaved());
        assert_eq!(stacked.file_name(), "artwork.png");
        assert_eq!(stacked.session().document().layer_ids().count(), 2);
        let asked = close_requested_frame(&mut stacked);
        assert!(asked.commands.contains(&egui::ViewportCommand::CancelClose));
        stacked.undo();
        assert!(!stacked.unsaved());

        let (mut renamed, platform) = app();
        let id = renamed.active();
        renamed.rename_layer(id, "Sketch".into());
        confirm_export(&mut renamed, &platform, "sketch.png");
        assert!(renamed.unsaved());
        assert_eq!(
            renamed.session().document().layer_name(id).unwrap(),
            "Sketch"
        );

        let (mut hidden, platform) = app();
        hidden.set_layer_visible(hidden.active(), false);
        confirm_export(&mut hidden, &platform, "hidden.png");
        assert!(hidden.unsaved());
        assert!(
            !hidden
                .session()
                .document()
                .is_visible(hidden.active())
                .unwrap()
        );

        let (mut faded, platform) = app();
        faded.set_layer_opacity(0.4);
        confirm_export(&mut faded, &platform, "faded.png");
        assert!(faded.unsaved());
        assert_eq!(
            faded
                .session()
                .document()
                .opacity(faded.active())
                .unwrap()
                .value(),
            0.4
        );
    }

    fn confirm_export(app: &mut LascauxApp, platform: &FakePlatform, file_name: &str) {
        app.export();
        let (_, _, reply) = platform.take_export();
        reply.send(FileEvent::Exported {
            file_name: file_name.to_string(),
        });
        app.receive_file_events();
    }

    fn take_save(platform: &FakePlatform) -> (ProjectSave, Vec<u8>, Reply) {
        match platform.requests.borrow_mut().pop() {
            Some(Request::Save { save, bytes, reply }) => (save, bytes, reply),
            _ => panic!("expected a project save"),
        }
    }

    #[test]
    fn each_save_writes_the_document_on_screen() {
        let (mut app, platform) = app();
        let startup = app.document_id.unwrap();
        open_with(
            &mut app,
            &platform,
            opened("painting-b.lascaux", project_bytes(&photo()).unwrap()),
        );
        let other = app.document_id.unwrap();
        assert_ne!(startup, other);

        app.switch_to(startup);
        app.rotate();
        let startup_bytes = project_bytes(app.session().document()).unwrap();
        app.save(false);
        let (save, bytes, reply) = take_save(&platform);
        assert_eq!(save.document(), startup);
        assert_eq!(bytes, startup_bytes);
        reply.send(FileEvent::ProjectSaved {
            file_name: "untitled.lascaux".to_string(),
        });
        app.receive_file_events();

        app.switch_to(other);
        app.rotate();
        let other_bytes = project_bytes(app.session().document()).unwrap();
        assert_ne!(startup_bytes, other_bytes);
        app.save(false);
        let (save, bytes, reply) = take_save(&platform);
        assert_eq!(save.document(), other);
        assert_eq!(bytes, other_bytes);
        reply.send(FileEvent::ProjectSaved {
            file_name: "painting-b.lascaux".to_string(),
        });
        app.receive_file_events();

        app.switch_to(startup);
        assert_eq!(app.file_name(), "untitled.lascaux");
        assert!(!app.unsaved());
        app.switch_to(other);
        assert_eq!(app.file_name(), "painting-b.lascaux");
        assert!(!app.unsaved());
    }

    #[test]
    fn closing_the_window_names_every_unsaved_document() {
        let (mut app, _platform) = app();
        app.rotate();
        app.install(
            Document::new(2, 2).unwrap(),
            "second.png".to_string(),
            false,
        );
        app.rotate();
        app.install(Document::new(3, 3).unwrap(), "third.png".to_string(), false);
        app.rotate();
        let blocked = close_requested_frame(&mut app);
        assert!(
            blocked
                .commands
                .contains(&egui::ViewportCommand::CancelClose)
        );
        let prompt = app.discard_prompt();
        assert!(prompt.contains("3 documents"), "{prompt}");
        assert!(prompt.contains("untitled.png"), "{prompt}");
        assert!(prompt.contains("second.png"), "{prompt}");
        assert!(prompt.contains("third.png"), "{prompt}");
    }

    #[test]
    fn the_tool_stays_when_another_document_opens() {
        let (mut app, _platform) = app();
        let first = app.document_id.unwrap();
        app.select_tool(Tool::Zoom);
        app.install(Document::new(2, 2).unwrap(), "other.png".to_string(), false);
        assert_eq!(app.tool(), Tool::Zoom);
        app.switch_to(first);
        assert_eq!(app.tool(), Tool::Zoom);
        assert_eq!(app.file_name(), "untitled.png");
    }

    #[test]
    fn an_empty_studio_can_create_and_open_another_document() {
        let (mut app, platform) = app();
        app.close_document();
        assert!(app.document_id.is_none());
        assert_eq!(app.studio.documents().count(), 0);

        app.new_document();
        assert!(matches!(
            &app.modal,
            Modal::NewDocument { width_text, height_text }
                if width_text == "256" && height_text == "256"
        ));
        set_new_size(&mut app, "0", "1");
        app.create_document();
        assert!(app.document_id.is_none());
        assert!(!app.status().is_empty());
        assert!(matches!(app.modal, Modal::NewDocument { .. }));
        set_new_size(&mut app, "4", "3");
        app.create_document();
        assert_eq!(app.session().document().width(), 4);
        assert_eq!(app.session().document().height(), 3);
        assert!(app.status().is_empty());

        app.close_document();
        app.open_blur();
        assert!(matches!(app.modal, Modal::None));
        app.open();
        platform.take_open().send(FileEvent::Cancelled);
        app.receive_file_events();
        assert!(app.document_id.is_none());
        assert!(app.status().is_empty());

        let message = "could not read painting.png: permission denied";
        open_with(&mut app, &platform, FileEvent::Failed(message.to_string()));
        assert!(app.document_id.is_none());
        assert_eq!(app.status(), message);

        open_with(
            &mut app,
            &platform,
            opened("broken.png", b"not a png".to_vec()),
        );
        assert!(app.document_id.is_none());
        assert!(app.status().contains("could not open broken.png"));

        open_with(&mut app, &platform, opened("painting.png", photo_png()));
        assert!(app.document_id.is_some());
        assert_eq!(app.file_name(), "painting.png");
        assert!(app.status().is_empty());
        assert_eq!(app.studio.documents().count(), 1);
    }

    #[test]
    fn a_project_destination_belongs_to_one_document() {
        let mut studio = super::Studio::new();
        let first = studio.open(Document::new(1, 1).unwrap());
        let second = studio.open(Document::new(1, 1).unwrap());
        let mut destinations = super::ProjectDestinations::default();
        destinations.remember_pending("painting-a.lascaux".to_string());
        destinations.bind(first, true);
        destinations.remember_pending("painting-b.lascaux".to_string());
        destinations.bind(second, true);
        assert_eq!(
            destinations.destination(first).map(String::as_str),
            Some("painting-a.lascaux")
        );
        assert_eq!(
            destinations.destination(second).map(String::as_str),
            Some("painting-b.lascaux")
        );
        destinations.bind(first, false);
        assert!(destinations.destination(first).is_none());
        assert_eq!(
            destinations.destination(second).map(String::as_str),
            Some("painting-b.lascaux")
        );
        destinations.release(second);
        assert!(destinations.destination(second).is_none());
        destinations.remember(second, "painting-b-again.lascaux".to_string());
        assert!(destinations.destination(second).is_none());
        destinations.remember(first, "painting-a-again.lascaux".to_string());
        assert_eq!(
            destinations.destination(first).map(String::as_str),
            Some("painting-a-again.lascaux")
        );
    }

    #[test]
    fn a_startup_document_and_a_browser_project_keep_their_save_destination() {
        let mut studio = super::Studio::new();
        let startup = studio.open(Document::new(1, 1).unwrap());
        let project = studio.open(Document::new(1, 1).unwrap());
        let mut destinations = super::ProjectDestinations::default();

        destinations.bind(startup, false);
        assert!(destinations.destination(startup).is_none());
        destinations.remember(startup, "untitled.lascaux".to_string());
        assert_eq!(
            destinations.destination(startup).map(String::as_str),
            Some("untitled.lascaux")
        );

        destinations.bind(project, true);
        assert!(destinations.destination(project).is_none());
        destinations.remember(project, "painting.lascaux".to_string());
        assert_eq!(
            destinations.destination(project).map(String::as_str),
            Some("painting.lascaux")
        );

        destinations.release(project);
        destinations.remember(project, "painting-again.lascaux".to_string());
        assert!(destinations.destination(project).is_none());
        assert_eq!(
            destinations.destination(startup).map(String::as_str),
            Some("untitled.lascaux")
        );
    }

    #[test]
    fn the_startup_document_is_registered_when_the_window_opens() {
        let (_app, platform) = app();
        assert_eq!(platform.binds(), 1);
    }

    fn layered_document() -> Document {
        let mut document = Document::new(1, 1).unwrap();
        let bottom = document.layer_ids().next().unwrap();
        document
            .set_pixel(
                bottom,
                0,
                0,
                Rgba {
                    r: 12,
                    g: 34,
                    b: 56,
                    a: 0,
                },
            )
            .unwrap();
        document.rename_layer(bottom, "Under").unwrap();
        document.set_visible(bottom, false).unwrap();
        let top = document.add_layer();
        document.rename_layer(top, "Over").unwrap();
        document
            .set_pixel(
                top,
                0,
                0,
                Rgba {
                    r: 9,
                    g: 8,
                    b: 7,
                    a: 255,
                },
            )
            .unwrap();
        let mut session = Session::new(document);
        session
            .execute(Command::SetLayerOpacity {
                id: top,
                opacity: 0.4,
            })
            .unwrap();
        session.document().clone()
    }

    #[test]
    fn save_confirms_only_the_revision_that_was_written() {
        let (mut app, platform) = app();
        app.install(layered_document(), "artwork.png".into(), false);
        let before = app.session().revision();
        app.save(false);
        let (save, bytes, reply) = take_save(&platform);
        assert!(matches!(save, ProjectSave::Save { .. }));
        assert_eq!(app.session().revision(), before);
        assert!(!app.file_menu_enabled());

        app.add_layer();
        let during = app.session().revision();
        reply.send(FileEvent::ProjectSaved {
            file_name: "artwork.lascaux".into(),
        });
        app.receive_file_events();
        assert_eq!(app.session().revision(), during);
        assert!(app.unsaved());
        assert_eq!(app.file_name(), "artwork.lascaux");
        assert_eq!(app.session().document().layer_ids().count(), 3);
        let opened = lascaux_engine::document_from_project(&bytes).unwrap();
        assert_eq!(opened.layer_ids().count(), 2);
        assert!(app.file_menu_enabled());

        app.undo();
        app.save(true);
        let (_, bytes, reply) = take_save(&platform);
        reply.send(FileEvent::ProjectSaved {
            file_name: "kept.lascaux".into(),
        });
        app.receive_file_events();
        assert!(!app.unsaved());
        assert_eq!(app.file_name(), "kept.lascaux");
        assert_eq!(app.export_name(), "artwork.png");
        let opened = lascaux_engine::document_from_project(&bytes).unwrap();
        let bottom = opened.layer_ids().next().unwrap();
        assert_eq!(opened.layer_name(bottom).unwrap(), "Under");
        assert!(!opened.is_visible(bottom).unwrap());
        app.undo();
        assert!(!app.unsaved());
    }

    #[test]
    fn a_save_records_the_written_revision_when_later_edits_exist() {
        let (mut app, platform) = app();
        let id = app.active();
        let original = app.session().document().pixel(id, 0, 0).unwrap();
        app.rotate();
        let rotated = app.session().document().pixel(id, 0, 0).unwrap();
        assert_ne!(original, rotated);
        app.save(false);
        app.add_layer();
        let (_, bytes, reply) = take_save(&platform);
        reply.send(FileEvent::ProjectSaved {
            file_name: "artwork.lascaux".into(),
        });
        app.receive_file_events();
        assert!(app.unsaved());
        assert!(app.status().contains("Newer edits are still unsaved."));
        let written = lascaux_engine::document_from_project(&bytes).unwrap();
        assert_eq!(written.layer_ids().count(), 1);
        assert_eq!(written.pixel(id, 0, 0).unwrap(), rotated);

        app.undo();
        assert!(!app.unsaved());
        assert_eq!(app.session().document().pixel(id, 0, 0).unwrap(), rotated);

        app.undo();
        assert!(app.unsaved());
        assert_eq!(app.session().document().pixel(id, 0, 0).unwrap(), original);
        app.redo();
        assert!(!app.unsaved());
        app.redo();
        assert!(app.unsaved());
        assert_eq!(app.session().document().layer_ids().count(), 2);
    }

    #[test]
    fn cancelled_failed_or_downloaded_save_keeps_the_document() {
        let (mut app, platform) = app();
        app.rotate();
        let edited = current(&app);

        app.save(false);
        drop(take_save(&platform).2);
        app.receive_file_events();
        assert!(app.unsaved());
        assert_eq!(current(&app), edited);
        assert_eq!(app.file_name(), "untitled.png");

        app.save(false);
        let (_, _, reply) = take_save(&platform);
        reply.send(FileEvent::Failed(
            "could not write project: disk full".into(),
        ));
        app.receive_file_events();
        assert!(app.unsaved());
        assert_eq!(app.status(), "could not write project: disk full");
        assert_eq!(current(&app), edited);

        app.save(false);
        let (_, _, reply) = take_save(&platform);
        reply.send(FileEvent::DownloadStarted {
            file_name: "untitled.lascaux".into(),
        });
        app.receive_file_events();
        assert!(app.unsaved());
        assert_eq!(app.file_name(), "untitled.png");
        assert!(app.status().contains("untitled.lascaux"));
    }

    #[test]
    fn open_project_restores_layers_and_a_bad_project_does_not() {
        let (mut app, platform) = app();
        let document = layered_document();
        let bytes = lascaux_engine::project_bytes(&document).unwrap();
        let bottom = document.layer_ids().next().unwrap();
        open_with(
            &mut app,
            &platform,
            opened("painting.lascaux", bytes.clone()),
        );
        assert!(!app.unsaved());
        assert_eq!(app.file_name(), "painting.lascaux");
        assert_eq!(app.export_name(), "painting.png");
        let opened_doc = app.session().document();
        assert_eq!(opened_doc.layer_name(bottom).unwrap(), "Under");
        assert!(!opened_doc.is_visible(bottom).unwrap());
        assert_eq!(
            opened_doc
                .opacity(opened_doc.layer_ids().last().unwrap())
                .unwrap()
                .value(),
            0.4
        );
        assert_eq!(
            opened_doc.pixel(bottom, 0, 0).unwrap(),
            Some(Rgba {
                r: 12,
                g: 34,
                b: 56,
                a: 0
            })
        );

        app.rotate();
        let edited = current(&app);
        open_with(
            &mut app,
            &platform,
            opened("broken.lascaux", b"PK\x03\x04not a zip".to_vec()),
        );
        assert_eq!(current(&app), edited);
        assert!(app.status().contains("broken.lascaux"));
        assert_eq!(app.file_name(), "painting.lascaux");
    }

    #[test]
    fn download_of_a_png_does_not_clear_unsaved_edits() {
        let (mut app, platform) = app();
        app.rotate();
        app.export();
        let (_, _, reply) = platform.take_export();
        reply.send(FileEvent::DownloadStarted {
            file_name: "untitled.png".into(),
        });
        app.receive_file_events();
        assert!(app.unsaved());
        assert_eq!(app.file_name(), "untitled.png");
        assert!(app.status().contains("untitled.png"));
    }

    #[test]
    fn closing_with_unsaved_edits_asks_first() {
        let (mut app, _platform) = app();
        let clean = close_requested_frame(&mut app);
        assert!(!clean.commands.contains(&egui::ViewportCommand::CancelClose));
        assert!(matches!(app.modal, Modal::None));

        app.rotate();
        let edited = close_requested_frame(&mut app);
        assert!(
            edited
                .commands
                .contains(&egui::ViewportCommand::CancelClose)
        );
        assert!(matches!(app.modal, Modal::ConfirmDiscard(Discard::Close)));

        app.close_modal();
        frame_uploads(&mut app);
        assert!(matches!(app.modal, Modal::None));

        close_requested_frame(&mut app);
        app.confirm_discard();
        let discarded = close_requested_frame(&mut app);
        assert!(discarded.commands.contains(&egui::ViewportCommand::Close));
        assert!(
            !discarded
                .commands
                .contains(&egui::ViewportCommand::CancelClose)
        );
        assert!(app.unsaved());
    }

    #[test]
    fn canvas_texture_uploads_only_when_the_document_changes() {
        let (mut app, platform) = app();

        assert_eq!(
            frame_uploads(&mut app),
            [document_pixels(app.session().document())]
        );
        assert_eq!(frame_uploads(&mut app), []);

        app.rotate();
        assert_eq!(
            frame_uploads(&mut app),
            [document_pixels(app.session().document())]
        );
        assert_eq!(frame_uploads(&mut app), []);

        app.undo();
        assert_eq!(
            frame_uploads(&mut app),
            [document_pixels(app.session().document())]
        );
        assert_eq!(frame_uploads(&mut app), []);

        app.undo();
        assert!(!app.status().is_empty());
        assert_eq!(frame_uploads(&mut app), []);

        open_with(&mut app, &platform, opened("photo.png", photo_png()));
        assert_eq!(frame_uploads(&mut app), [document_pixels(&photo())]);
        assert_eq!(frame_uploads(&mut app), []);
    }

    #[test]
    fn resize_undo_restores_canvas_size() {
        let (mut app, _platform) = app();
        assert_eq!(canvas_size(&app), (4, 4));
        let bytes = app.session().document().composite_rgba8();
        let opaque = bytes.chunks(4).filter(|pixel| pixel[3] != 0).count();
        assert!(opaque >= 2, "startup canvas needs opaque pixels");

        app.open_resize();
        set_resize_size(&mut app, "6", "3");
        app.confirm_resize();
        assert_eq!(canvas_size(&app), (6, 3));

        app.undo();
        assert_eq!(canvas_size(&app), (4, 4));
    }

    #[test]
    fn failed_commands_leave_canvas_size() {
        let (mut app, _platform) = app();
        app.undo();
        assert_eq!(canvas_size(&app), (4, 4));

        app.open_resize();
        set_resize_size(&mut app, "8", "2");
        app.confirm_resize();
        assert_eq!(canvas_size(&app), (8, 2));

        app.open_resize();
        set_resize_size(&mut app, "0", "2");
        app.confirm_resize();
        assert_eq!(canvas_size(&app), (8, 2));
        assert!(matches!(app.modal, Modal::Resize { .. }));

        set_resize_size(&mut app, "many", "2");
        app.confirm_resize();
        assert_eq!(canvas_size(&app), (8, 2));
    }

    #[test]
    fn wheel_and_pinch_zoom_around_the_pointer() {
        let (mut app, _platform) = placed_app();
        let (fitted, screen) = placement(&app);
        let pointer = screen.rect.center() + egui::vec2(60.0, -45.0);
        let under = document_point(&app, pointer);

        send(
            &mut app,
            vec![
                egui::Event::PointerMoved(pointer),
                wheel(egui::vec2(0.0, 5.0)),
            ],
        );
        let (wheeled_in, _) = placement(&app);
        assert!(wheeled_in.zoom() > fitted.zoom());
        assert_near(document_point(&app, pointer), under);

        send(&mut app, vec![wheel(egui::vec2(0.0, -5.0))]);
        let (wheeled_out, _) = placement(&app);
        assert!(wheeled_out.zoom() < wheeled_in.zoom());
        assert_near(document_point(&app, pointer), under);

        pinch(&mut app, pointer, 1.5);
        let (spread, _) = placement(&app);
        assert!(spread.zoom() > wheeled_out.zoom());
        assert_near(document_point(&app, pointer), under);

        pinch(&mut app, pointer, 0.25);
        assert!(placement(&app).0.zoom() < spread.zoom());
        assert_near(document_point(&app, pointer), under);
    }

    #[test]
    fn space_drag_pans_and_a_zoom_tool_drag_does_not() {
        let (mut app, _platform) = placed_app();
        app.select_tool(Tool::Zoom);
        let (fitted, screen) = placement(&app);
        let from = screen.rect.center() + egui::vec2(-20.0, 10.0);
        let to = from + egui::vec2(70.0, -30.0);
        let under = document_point(&app, from);

        drag(&mut app, from, to, true);
        let (panned, _) = placement(&app);
        assert_eq!(panned.zoom(), fitted.zoom());
        assert_near(document_point(&app, to), under);

        drag(&mut app, to, from, false);
        assert_eq!(placement(&app).0, panned);
    }

    #[test]
    fn zoom_tool_click_steps_in_and_alt_click_steps_out() {
        let (mut app, _platform) = placed_app();
        app.select_tool(Tool::Zoom);
        let (fitted, screen) = placement(&app);
        assert_eq!(fitted.zoom(), 2.0, "the test document fits at 200%");
        let target = screen.rect.center() + egui::vec2(-80.0, 35.0);
        let under = document_point(&app, target);

        click(&mut app, target, egui::Modifiers::NONE);
        assert_eq!(placement(&app).0.zoom(), 3.0);
        assert_near(document_point(&app, target), under);

        click(&mut app, target, egui::Modifiers::ALT);
        assert_eq!(placement(&app).0.zoom(), 2.0);
        click(&mut app, target, egui::Modifiers::ALT);
        assert_eq!(placement(&app).0.zoom(), 1.0);
        assert_near(document_point(&app, target), under);
    }

    #[test]
    fn navigation_leaves_the_document_and_history_alone() {
        let (mut app, _platform) = placed_app();
        let blank = current(&app);
        app.rotate();
        frame_uploads(&mut app);
        let revision = app.session().revision();
        let edited = current(&app);
        assert!(app.unsaved());
        let (_, screen) = placement(&app);
        let point = screen.rect.center() + egui::vec2(30.0, 20.0);

        let mut uploads = send(
            &mut app,
            vec![
                egui::Event::PointerMoved(point),
                wheel(egui::vec2(0.0, 5.0)),
            ],
        );
        uploads.extend(pinch(&mut app, point, 0.5));
        uploads.extend(drag(&mut app, point, point + egui::vec2(40.0, 25.0), true));
        app.select_tool(Tool::Zoom);
        uploads.extend(click(&mut app, point, egui::Modifiers::NONE));
        app.view_mut().fit();
        uploads.extend(frame_uploads(&mut app));
        app.show_actual_size();
        uploads.extend(frame_uploads(&mut app));

        assert_eq!(uploads, []);
        assert_eq!(app.session().revision(), revision);
        assert!(app.unsaved());
        assert_eq!(current(&app), edited);

        app.undo();
        assert_eq!(current(&app), blank);
        app.undo();
        assert_eq!(app.status(), EngineError::EmptyHistory.to_string());
        app.redo();
        assert_eq!(current(&app), edited);
    }

    #[test]
    fn export_after_navigating_keeps_transparent_pixels_transparent() {
        let (mut app, platform) = app();
        frame_uploads(&mut app);
        let transparent = |pixels: &[u8]| pixels.chunks(4).filter(|pixel| pixel[3] == 0).count();
        assert!(transparent(&app.session().document().composite_rgba8()) > 0);
        let (_, screen) = placement(&app);
        let point = screen.rect.center() + egui::vec2(10.0, -10.0);

        pinch(&mut app, point, 0.5);
        drag(&mut app, point, point + egui::vec2(30.0, 10.0), true);
        app.select_tool(Tool::Zoom);
        click(&mut app, point, egui::Modifiers::ALT);
        app.export();

        let (_, bytes, _reply) = platform.take_export();
        let exported = document_from_png(&bytes).unwrap();
        assert_eq!(snapshot(&exported), current(&app));
        assert_eq!(
            transparent(&exported.composite_rgba8()),
            transparent(&app.session().document().composite_rgba8())
        );
    }

    #[test]
    fn open_and_new_reset_the_view_to_fit() {
        let (mut app, platform) = placed_app();
        let (fitted, screen) = placement(&app);
        pinch(&mut app, screen.rect.center(), 0.5);
        assert_ne!(placement(&app).0, fitted);

        open_with(&mut app, &platform, opened("photo.png", photo_png()));
        frame_uploads(&mut app);
        let (view, screen) = placement(&app);
        assert_eq!(view, Viewport::Fit.view(egui::vec2(3.0, 2.0), screen));

        pinch(&mut app, screen.rect.center(), 0.5);
        assert_ne!(placement(&app).0, view);
        app.new_document();
        set_new_size(&mut app, "5", "2");
        app.create_document();
        frame_uploads(&mut app);
        let (view, screen) = placement(&app);
        assert_eq!(view, Viewport::Fit.view(egui::vec2(5.0, 2.0), screen));
    }

    #[test]
    fn fit_on_screen_and_actual_size_place_the_document() {
        let (mut app, _platform) = placed_app();
        let (fitted, screen) = placement(&app);
        let middle = screen.rect.center();

        app.show_actual_size();
        frame_uploads(&mut app);
        assert_eq!(placement(&app).0.zoom(), 1.0);
        assert_near(document_point(&app, middle), egui::pos2(150.0, 100.0));

        pinch(&mut app, middle + egui::vec2(90.0, 40.0), 3.0);
        let centered = document_point(&app, middle);
        app.show_actual_size();
        frame_uploads(&mut app);
        assert_eq!(placement(&app).0.zoom(), 1.0);
        assert_near(document_point(&app, middle), centered);

        app.view_mut().fit();
        frame_uploads(&mut app);
        assert_eq!(placement(&app).0, fitted);
    }

    #[test]
    fn shortcuts_run_the_menu_commands() {
        let (mut app, platform) = placed_app();
        let document = egui::vec2(300.0, 200.0);
        let (fitted, screen) = placement(&app);
        assert_eq!(fitted, Viewport::Fit.view(document, screen));

        pinch(&mut app, screen.rect.center(), 0.5);
        assert_ne!(placement(&app).0.zoom(), fitted.zoom());
        press(&mut app, egui::Key::Num0, egui::Modifiers::COMMAND);
        let (view, screen) = placement(&app);
        assert_eq!(view, Viewport::Fit.view(document, screen));
        assert_eq!(app.ctx.zoom_factor(), 1.0);

        press(&mut app, egui::Key::Num1, egui::Modifiers::COMMAND);
        assert_eq!(placement(&app).0.zoom(), 1.0);

        let before = current(&app);
        app.rotate();
        let rotated = current(&app);
        press(&mut app, egui::Key::Z, egui::Modifiers::COMMAND);
        assert_eq!(current(&app), before);
        press(
            &mut app,
            egui::Key::Z,
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        );
        assert_eq!(current(&app), rotated);

        assert_eq!(app.tool(), Tool::Hand);
        press(&mut app, egui::Key::Z, egui::Modifiers::NONE);
        assert_eq!(app.tool(), Tool::Zoom);
        press(&mut app, egui::Key::H, egui::Modifiers::NONE);
        assert_eq!(app.tool(), Tool::Hand);

        press(&mut app, egui::Key::N, egui::Modifiers::COMMAND);
        assert!(matches!(app.modal, Modal::NewDocument { .. }));
        app.close_modal();

        press(&mut app, egui::Key::O, egui::Modifiers::COMMAND);
        assert!(!app.file_menu_enabled());
        drop(platform.take_open());
    }

    #[test]
    fn shift_or_ctrl_h_does_not_select_hand() {
        let (mut app, _platform) = app();
        app.select_tool(Tool::Zoom);
        press(&mut app, egui::Key::H, egui::Modifiers::SHIFT);
        assert_eq!(app.tool(), Tool::Zoom);
        press(&mut app, egui::Key::H, egui::Modifiers::CTRL);
        assert_eq!(app.tool(), Tool::Zoom);
    }

    #[test]
    fn shortcuts_do_nothing_while_a_text_field_is_focused() {
        let (mut app, _platform) = app();
        app.select_tool(Tool::Zoom);
        app.rotate();
        let revision = app.session().revision();
        let edited = current(&app);

        app.open_resize();
        frame_uploads(&mut app);
        app.ctx
            .memory_mut(|memory| memory.request_focus(egui::Id::unique("resize-width")));
        assert!(app.ctx.text_edit_focused());

        press(&mut app, egui::Key::H, egui::Modifiers::NONE);
        assert_eq!(app.tool(), Tool::Zoom);
        press(&mut app, egui::Key::Z, egui::Modifiers::COMMAND);
        assert_eq!(app.session().revision(), revision);
        assert_eq!(current(&app), edited);
        press(&mut app, egui::Key::Num0, egui::Modifiers::COMMAND);
        assert_eq!(app.ctx.zoom_factor(), 1.0);
        assert_eq!(current(&app), edited);
    }

    #[test]
    fn new_and_open_shortcuts_wait_until_the_file_task_finishes() {
        let (mut app, platform) = app();
        app.open();
        assert_eq!(platform.requests.borrow().len(), 1);

        press(&mut app, egui::Key::N, egui::Modifiers::COMMAND);
        assert!(matches!(app.modal, Modal::None));
        press(&mut app, egui::Key::O, egui::Modifiers::COMMAND);
        assert_eq!(platform.requests.borrow().len(), 1);
        assert!(!app.file_menu_enabled());
    }

    #[test]
    fn cancel_resize_and_blur_keeps_the_document_and_confirm_applies_it() {
        let (mut app, _platform) = app();
        app.rotate();
        let revision = app.session().revision();
        let pixels = current(&app);
        assert!(app.unsaved());

        app.open_resize();
        set_resize_size(&mut app, "9", "9");
        app.cancel_resize_or_blur();
        assert!(matches!(app.modal, Modal::None));
        assert!(app.status().is_empty());
        assert_eq!(app.session().revision(), revision);
        assert_eq!(current(&app), pixels);
        assert!(app.unsaved());

        app.open_blur();
        set_blur_radius(&mut app, "4");
        app.cancel_resize_or_blur();
        assert!(matches!(app.modal, Modal::None));
        assert!(app.status().is_empty());
        assert_eq!(app.session().revision(), revision);
        assert_eq!(current(&app), pixels);
        assert!(app.unsaved());

        app.open_resize();
        set_resize_size(&mut app, "6", "3");
        app.confirm_resize();
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(canvas_size(&app), (6, 3));
        assert_ne!(app.session().revision(), revision);

        let resized = app.session().revision();
        app.open_blur();
        set_blur_radius(&mut app, "1");
        app.confirm_blur();
        assert!(matches!(app.modal, Modal::None));
        assert!(app.status().is_empty());
        assert_ne!(app.session().revision(), resized);
        assert_ne!(current(&app), pixels);
    }

    #[test]
    fn dialogs_and_tool_changes_do_not_upload_or_edit() {
        let (mut app, _platform) = placed_app();
        let revision = app.session().revision();
        let pixels = current(&app);
        let unsaved = app.unsaved();

        app.open_resize();
        let mut uploads = frame_uploads(&mut app);
        app.cancel_resize_or_blur();
        uploads.extend(frame_uploads(&mut app));

        app.open_blur();
        uploads.extend(frame_uploads(&mut app));
        app.cancel_resize_or_blur();
        uploads.extend(frame_uploads(&mut app));

        app.select_tool(Tool::Zoom);
        uploads.extend(frame_uploads(&mut app));

        assert_eq!(uploads, []);
        assert_eq!(app.session().revision(), revision);
        assert_eq!(current(&app), pixels);
        assert_eq!(app.unsaved(), unsaved);
    }

    #[test]
    fn fit_follows_a_smaller_screen_until_the_zoom_is_fixed() {
        let (mut app, _platform) = placed_app();
        let document = egui::vec2(300.0, 200.0);
        let smaller = egui::vec2(800.0, 500.0);
        frame_at(&mut app, egui::RawInput::default(), smaller);
        let (view, screen) = placement(&app);
        assert_eq!(view, Viewport::Fit.view(document, screen));

        let pointer = screen.rect.center();
        frame_at(
            &mut app,
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(pointer), egui::Event::Zoom(1.5)],
                ..Default::default()
            },
            smaller,
        );
        let fixed = placement(&app).0.zoom();
        assert_ne!(fixed, view.zoom());

        frame_at(
            &mut app,
            egui::RawInput::default(),
            egui::vec2(700.0, 420.0),
        );
        assert_eq!(placement(&app).0.zoom(), fixed);
    }

    fn red_under_blue() -> Document {
        let mut document = Document::new(1, 1).unwrap();
        let bottom = document.layer_ids().next().unwrap();
        document
            .set_pixel(
                bottom,
                0,
                0,
                Rgba {
                    r: 255,
                    g: 0,
                    b: 0,
                    a: 255,
                },
            )
            .unwrap();
        let top = document.add_layer();
        document
            .set_pixel(
                top,
                0,
                0,
                Rgba {
                    r: 0,
                    g: 0,
                    b: 255,
                    a: 255,
                },
            )
            .unwrap();
        document
    }

    #[test]
    fn add_layer_selects_the_new_layer_and_undo_restores_one() {
        let (mut app, _platform) = app();
        let before = app.session().document().layer_ids().count();
        let revision = app.session().revision();
        app.add_layer();
        assert_eq!(app.session().document().layer_ids().count(), before + 1);
        assert_eq!(
            app.active(),
            app.session().document().layer_ids().last().unwrap()
        );
        assert_ne!(app.session().revision(), revision);
        app.undo();
        assert_eq!(app.session().document().layer_ids().count(), before);
        assert!(
            app.session()
                .document()
                .layer_ids()
                .any(|id| id == app.active())
        );
    }

    #[test]
    fn duplicate_layer_copies_pixels_and_undo_restores_the_stack() {
        let (mut app, _platform) = app();
        let source = app.active();
        let pixel = app.session().document().pixel(source, 0, 0).unwrap();
        let before: Vec<_> = app.session().document().layer_ids().collect();
        app.duplicate_layer();
        let copy = app.active();
        assert_ne!(copy, source);
        assert_eq!(app.session().document().pixel(copy, 0, 0).unwrap(), pixel);
        let mut expected = before.clone();
        let index = expected.iter().position(|id| *id == source).unwrap();
        expected.insert(index + 1, copy);
        assert_eq!(
            app.session().document().layer_ids().collect::<Vec<_>>(),
            expected
        );
        app.undo();
        assert_eq!(
            app.session().document().layer_ids().collect::<Vec<_>>(),
            before
        );
        assert!(
            app.session()
                .document()
                .layer_ids()
                .any(|id| id == app.active())
        );
    }

    #[test]
    fn rename_layer_undo_and_empty_name() {
        let (mut app, _platform) = app();
        let id = app.active();
        app.rename_layer(id, "Sky".into());
        assert_eq!(app.session().document().layer_name(id).unwrap(), "Sky");
        app.undo();
        assert_eq!(app.session().document().layer_name(id).unwrap(), "Layer 1");
        app.redo();
        let revision = app.session().revision();
        app.rename_layer(id, String::new());
        assert_eq!(app.session().document().layer_name(id).unwrap(), "Sky");
        assert_eq!(app.session().revision(), revision);
        assert_eq!(app.status(), DocumentError::EmptyName.to_string());
    }

    #[test]
    fn move_layer_changes_order_and_the_composite() {
        let (mut app, _platform) = app();
        app.install(red_under_blue(), "colors.png".into(), false);
        let top = app.active();
        let bottom = app.session().document().layer_ids().next().unwrap();
        let blue = app.session().document().composite_rgba8();
        assert_eq!(&blue[..4], &[0, 0, 255, 255]);
        app.move_layer(top, -1);
        assert_eq!(
            app.session().document().layer_ids().collect::<Vec<_>>(),
            vec![top, bottom]
        );
        assert_eq!(
            &app.session().document().composite_rgba8()[..4],
            &[255, 0, 0, 255]
        );
        app.undo();
        assert_eq!(app.session().document().composite_rgba8(), blue);
    }

    #[test]
    fn hiding_and_opacity_change_the_composite_and_undo_restores_it() {
        let (mut app, _platform) = app();
        let start = app.session().document().composite_rgba8();
        app.set_layer_visible(app.active(), false);
        assert_ne!(app.session().document().composite_rgba8(), start);
        app.undo();
        assert_eq!(app.session().document().composite_rgba8(), start);
        app.set_layer_opacity(0.4);
        assert_ne!(app.session().document().composite_rgba8(), start);
        app.undo();
        assert_eq!(app.session().document().composite_rgba8(), start);
    }

    #[test]
    fn select_layer_leaves_the_session_and_opacity_uploads_once() {
        let (mut app, _platform) = app();
        frame_uploads(&mut app);
        let start = current(&app);
        app.rotate();
        app.add_layer();
        let added = app.active();
        frame_uploads(&mut app);
        app.undo();
        frame_uploads(&mut app);

        let revision = app.session().revision();
        let unsaved = app.unsaved();
        let active = app.active();
        app.select_layer(active);
        app.select_layer(LayerId::from_raw(u64::MAX));
        assert_eq!(app.active(), active);
        assert_eq!(app.session().revision(), revision);
        assert_eq!(app.unsaved(), unsaved);
        assert_eq!(frame_uploads(&mut app), []);

        app.undo();
        assert_eq!(current(&app), start);
        app.redo();
        app.redo();
        assert_eq!(app.session().document().layer_ids().last().unwrap(), added);

        let before = app.session().document().composite_rgba8();
        app.set_layer_opacity(0.4);
        assert_ne!(app.session().document().composite_rgba8(), before);
        assert_eq!(
            frame_uploads(&mut app),
            [document_pixels(app.session().document())]
        );
        assert_eq!(frame_uploads(&mut app), []);
    }

    #[test]
    fn delete_selects_the_survivor_and_the_last_layer_stays() {
        let (mut stacked, _platform) = app();
        stacked.install(red_under_blue(), "colors.png".into(), false);
        let survivor = stacked.session().document().layer_ids().next().unwrap();
        stacked.delete_layer();
        assert_eq!(
            stacked.session().document().layer_ids().collect::<Vec<_>>(),
            vec![survivor]
        );
        assert_eq!(stacked.active(), survivor);

        let (mut app, _platform) = app();
        let id = app.active();
        let revision = app.session().revision();
        app.delete_layer();
        assert_eq!(app.status(), DocumentError::LastLayer.to_string());
        assert_eq!(
            app.session().document().layer_ids().collect::<Vec<_>>(),
            vec![id]
        );
        assert_eq!(app.active(), id);
        assert_eq!(app.session().revision(), revision);
    }

    #[test]
    fn new_and_open_select_a_layer_in_the_installed_document() {
        let (mut app, platform) = app();
        app.add_layer();
        app.new_document();
        set_new_size(&mut app, "5", "2");
        app.create_document();
        app.confirm_discard();
        assert!(
            app.session()
                .document()
                .layer_ids()
                .any(|id| id == app.active())
        );
        assert_eq!(app.session().document().layer_ids().count(), 1);

        app.add_layer();
        open_with(&mut app, &platform, opened("photo.png", photo_png()));
        app.confirm_discard();
        assert!(
            app.session()
                .document()
                .layer_ids()
                .any(|id| id == app.active())
        );
        assert_eq!(app.session().document().layer_ids().count(), 1);
    }

    #[test]
    fn a_long_layer_name_keeps_the_canvas_where_it_was() {
        let (mut app, _platform) = placed_app();
        app.rename_layer(app.active(), "W".repeat(80));
        app.add_layer();
        app.rename_layer(app.active(), "M".repeat(80));
        frame_uploads(&mut app);
        frame_uploads(&mut app);
        app.show_actual_size();
        frame_uploads(&mut app);
        let middle = placement(&app).1.rect.center();
        assert_near(document_point(&app, middle), egui::pos2(150.0, 100.0));
    }

    #[test]
    fn layers_panel_builds_with_two_layers() {
        let (mut app, _platform) = app();
        app.add_layer();
        let _uploads = frame_uploads(&mut app);
        assert_eq!(app.session().document().layer_ids().count(), 2);
    }

    fn screen_to_doc(app: &LascauxApp, pos: egui::Pos2) -> [f32; 2] {
        let (view, screen) = placement(app);
        let point = view.screen_to_document(screen).mul_pos(pos);
        [point.x, point.y]
    }

    fn stroke_screen(app: &mut LascauxApp, from: egui::Pos2, to: egui::Pos2) {
        send(app, vec![egui::Event::PointerMoved(from)]);
        send(app, vec![button(from, true)]);
        send(app, vec![egui::Event::PointerMoved(to)]);
        send(app, vec![button(to, false)]);
    }

    fn paint_command(app: &LascauxApp, tool: StrokeTool, points: Vec<[f32; 2]>) -> Command {
        Command::PaintStroke {
            id: app.active(),
            tool,
            color: match tool {
                StrokeTool::Brush => Some(app.brush.color),
                StrokeTool::Eraser => None,
            },
            size: app.brush.size,
            opacity: app.brush.opacity,
            points,
        }
    }

    #[test]
    fn a_selection_keeps_the_unsaved_star() {
        let (mut app, platform) = app();
        frame_uploads(&mut app);
        assert!(!app.unsaved());
        assert!(!platform.unsaved.get());

        app.execute(Command::SelectAll);
        frame_uploads(&mut app);
        assert!(!app.unsaved());
        assert!(!platform.unsaved.get());
        assert!(matches!(app.session().selection(), Selection::Active(_)));

        app.undo();
        frame_uploads(&mut app);
        assert!(matches!(app.session().selection(), Selection::Inactive));
        assert!(!app.unsaved());
        assert!(!platform.unsaved.get());

        app.rotate();
        frame_uploads(&mut app);
        assert!(app.unsaved());
        assert!(platform.unsaved.get());

        app.execute(Command::SelectRectangle {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            mode: SelectionMode::Replace,
        });
        frame_uploads(&mut app);
        assert!(app.unsaved());
        assert!(platform.unsaved.get());

        app.undo();
        frame_uploads(&mut app);
        assert!(matches!(app.session().selection(), Selection::Inactive));
        assert!(app.unsaved());
        assert!(platform.unsaved.get());
    }

    #[test]
    fn brush_and_eraser_shortcuts_select_those_tools() {
        let (mut app, _platform) = placed_app();
        press(&mut app, egui::Key::B, egui::Modifiers::NONE);
        assert_eq!(app.tool(), Tool::Brush);
        press(&mut app, egui::Key::E, egui::Modifiers::NONE);
        assert_eq!(app.tool(), Tool::Eraser);
        press(&mut app, egui::Key::H, egui::Modifiers::NONE);
        press(&mut app, egui::Key::B, egui::Modifiers::SHIFT);
        assert_eq!(app.tool(), Tool::Hand);
        press(&mut app, egui::Key::E, egui::Modifiers::COMMAND);
        assert_eq!(app.tool(), Tool::Hand);
    }

    #[test]
    fn a_stroke_waits_for_pointer_up_then_matches_one_command() {
        let (mut app, _platform) = placed_app();
        press(&mut app, egui::Key::B, egui::Modifiers::NONE);
        let (_, screen) = placement(&app);
        let from = screen.rect.center();
        let to = from + egui::vec2(140.0, -36.0);
        let points = vec![screen_to_doc(&app, from), screen_to_doc(&app, to)];
        let source = app.session().document().clone();
        let before = current(&app);
        let revision = app.session().revision();

        send(&mut app, vec![egui::Event::PointerMoved(from)]);
        send(&mut app, vec![button(from, true)]);
        assert_eq!(app.session().revision(), revision);
        assert_eq!(current(&app), before);
        let preview = send(&mut app, vec![egui::Event::PointerMoved(to)]);
        assert!(!preview.is_empty(), "the stroke previews before it commits");
        assert_eq!(app.session().revision(), revision);
        assert_eq!(current(&app), before);

        send(&mut app, vec![button(to, false)]);
        assert_ne!(app.session().revision(), revision);
        assert_ne!(current(&app), before);
        let mut expected = Session::new(source);
        expected
            .execute(paint_command(&app, StrokeTool::Brush, points))
            .unwrap();
        assert_eq!(current(&app), snapshot(expected.document()));

        app.undo();
        assert_eq!(current(&app), before);
        app.redo();
        assert_eq!(current(&app), snapshot(expected.document()));
        app.undo();
        app.undo();
        assert_eq!(app.status(), EngineError::EmptyHistory.to_string());
    }

    #[test]
    fn a_still_pointer_skips_upload_and_undo_restores_the_previewed_stroke() {
        let (mut app, _platform) = placed_app();
        press(&mut app, egui::Key::B, egui::Modifiers::NONE);
        let (_, screen) = placement(&app);
        let from = screen.rect.center();
        let mid = from + egui::vec2(36.0, -12.0);
        let to = from + egui::vec2(80.0, 18.0);
        let before = app.session().document().composite_rgba8();
        let width = app.session().document().width() as usize;

        send(&mut app, vec![egui::Event::PointerMoved(from)]);
        let mut folded = before.clone();
        let mut partial = false;
        for events in [
            vec![button(from, true)],
            vec![egui::Event::PointerMoved(mid)],
            vec![],
            vec![egui::Event::PointerMoved(to)],
            vec![button(to, false)],
            vec![],
        ] {
            let idle = events.is_empty();
            let deltas = frame_deltas(&mut app, events);
            if idle {
                assert_eq!(deltas, []);
            }
            for (pos, image) in &deltas {
                if pos.is_some() {
                    partial = true;
                    assert!(
                        image.width() * image.height()
                            < width * app.session().document().height() as usize,
                        "a preview upload is a region of the canvas"
                    );
                }
                fold_delta(&mut folded, width, *pos, image);
            }
        }
        assert!(partial, "the stroke updates a region of the texture");
        assert_eq!(folded, app.session().document().composite_rgba8());
        assert!(!app.painting.is_drawing());

        app.undo();
        assert_eq!(app.session().document().composite_rgba8(), before);
        assert_eq!(
            frame_uploads(&mut app),
            vec![egui::ColorImage::from_rgba_unmultiplied(
                [width, app.session().document().height() as usize],
                &before,
            )]
        );
        app.undo();
        assert_eq!(app.status(), EngineError::EmptyHistory.to_string());
    }

    #[test]
    fn a_preview_stays_only_for_the_revision_the_stroke_committed() {
        let (mut app, _platform) = placed_app();
        press(&mut app, egui::Key::B, egui::Modifiers::NONE);
        let center = placement(&app).1.rect.center();
        stroke_screen(&mut app, center, center + egui::vec2(80.0, -24.0));
        let committed = document_pixels(app.session().document());

        app.set_layer_opacity(0.5);
        let faded = document_pixels(app.session().document());
        assert_ne!(faded, committed);
        assert_eq!(frame_uploads(&mut app), vec![faded]);

        app.undo();
        assert_eq!(frame_uploads(&mut app), vec![committed.clone()]);
        app.undo();
        let restored = document_pixels(app.session().document());
        assert_eq!(frame_uploads(&mut app), vec![restored]);
        app.redo();
        assert_eq!(frame_uploads(&mut app), vec![committed.clone()]);

        app.install(Document::new(8, 8).unwrap(), "other.png".into(), false);
        let replacement = document_pixels(app.session().document());
        assert_eq!(replacement.width(), 8);
        assert_ne!(replacement, committed);
        assert_eq!(frame_uploads(&mut app), vec![replacement]);
    }

    #[test]
    fn a_rejected_stroke_drops_the_preview_before_later_edits() {
        let (mut app, _platform) = app();
        frame_uploads(&mut app);
        press(&mut app, egui::Key::B, egui::Modifiers::NONE);
        let center = placement(&app).1.rect.center();
        send(&mut app, vec![egui::Event::PointerMoved(center)]);
        send(&mut app, vec![button(center, true)]);
        send(
            &mut app,
            vec![egui::Event::PointerMoved(center + egui::vec2(40.0, -16.0))],
        );
        let revision = app.session().revision();
        let before = document_pixels(app.session().document());
        app.execute(Command::PaintStroke {
            id: app.active(),
            tool: StrokeTool::Brush,
            color: Some(app.brush.color),
            size: 8_193.0,
            opacity: 1.0,
            points: vec![[0.5, 0.5]],
        });
        assert_eq!(app.session().revision(), revision);
        assert!(!app.painting.is_drawing());
        assert_eq!(
            app.status(),
            EngineError::Paint(PaintError::ExcessiveStroke).to_string()
        );
        assert_eq!(frame_uploads(&mut app), vec![before.clone()]);
        app.set_layer_opacity(0.5);
        let faded = document_pixels(app.session().document());
        assert_ne!(faded, before);
        assert_eq!(frame_uploads(&mut app), vec![faded]);
    }

    #[test]
    fn eraser_and_brush_leave_the_unselected_layer() {
        let (mut app, _platform) = app();
        app.install(red_under_blue(), "colors.png".into(), false);
        frame_uploads(&mut app);
        let bottom = app.session().document().layer_ids().next().unwrap();
        let top = app.active();
        assert_ne!(bottom, top);
        press(&mut app, egui::Key::B, egui::Modifiers::NONE);
        let center = placement(&app).1.rect.center();
        let before_top = app.session().document().pixel(top, 0, 0).unwrap();
        stroke_screen(&mut app, center, center);
        assert_eq!(
            app.session().document().pixel(bottom, 0, 0).unwrap(),
            Some(Rgba {
                r: 255,
                g: 0,
                b: 0,
                a: 255,
            })
        );
        assert_ne!(
            app.session().document().pixel(top, 0, 0).unwrap(),
            before_top
        );
        let painted = app.session().revision();
        let painted_pixel = app.session().document().pixel(top, 0, 0).unwrap();
        press(&mut app, egui::Key::E, egui::Modifiers::NONE);
        let center = placement(&app).1.rect.center();
        stroke_screen(&mut app, center, center);
        assert_eq!(
            app.session().document().pixel(top, 0, 0).unwrap(),
            Some(Rgba::TRANSPARENT)
        );
        app.undo();
        assert_eq!(app.session().revision(), painted);
        assert_eq!(
            app.session().document().pixel(top, 0, 0).unwrap(),
            painted_pixel
        );
    }

    #[test]
    fn a_zoomed_stroke_uses_document_coordinates() {
        let (mut app, _platform) = placed_app();
        press(&mut app, egui::Key::B, egui::Modifiers::NONE);
        let anchor = placement(&app).1.rect.center();
        pinch(&mut app, anchor, 3.0);
        assert!(placement(&app).0.zoom() > 2.0);
        let from = anchor + egui::vec2(-24.0, 18.0);
        let to = anchor + egui::vec2(48.0, -12.0);
        let points = vec![screen_to_doc(&app, from), screen_to_doc(&app, to)];
        let source = app.session().document().clone();
        stroke_screen(&mut app, from, to);
        let mut expected = Session::new(source);
        expected
            .execute(paint_command(&app, StrokeTool::Brush, points))
            .unwrap();
        assert_eq!(current(&app), snapshot(expected.document()));
    }

    #[test]
    fn cancelling_a_stroke_restores_the_committed_texture() {
        let (mut app, _platform) = placed_app();
        press(&mut app, egui::Key::B, egui::Modifiers::NONE);
        let original = document_pixels(app.session().document());
        let revision = app.session().revision();
        let before = current(&app);
        let center = placement(&app).1.rect.center();
        let to = center + egui::vec2(140.0, -36.0);

        send(&mut app, vec![egui::Event::PointerMoved(center)]);
        send(&mut app, vec![button(center, true)]);
        let preview = send(&mut app, vec![egui::Event::PointerMoved(to)]);
        assert_ne!(preview, vec![original.clone()]);
        assert!(!preview.is_empty(), "the stroke paints the preview texture");
        assert_eq!(app.session().revision(), revision);
        assert_eq!(current(&app), before);

        let restored = send(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::H,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(app.tool(), Tool::Hand);
        assert!(!app.painting.is_drawing());
        assert_eq!(restored, vec![original]);
        assert_eq!(app.session().revision(), revision);
        assert_eq!(current(&app), before);
        assert_eq!(frame_uploads(&mut app), []);
    }

    fn layer_png(pixel: Rgba) -> Vec<u8> {
        let mut document = Document::new(1, 1).unwrap();
        let id = document.layer_ids().next().unwrap();
        document.set_pixel(id, 0, 0, pixel).unwrap();
        png_bytes(&document).unwrap()
    }

    fn import_with(app: &mut LascauxApp, platform: &FakePlatform, event: FileEvent) {
        app.import_layer();
        platform.take_import().send(event);
        app.receive_file_events();
    }

    #[test]
    fn import_layer_inserts_above_the_active_layer_and_undo_restores_the_stack() {
        let (mut app, platform) = app();
        let file_name = app.file_name().to_string();
        let bottom = app.active();
        let bottom_pixel = app.session().document().pixel(bottom, 0, 0).unwrap();
        app.add_layer();
        let top = app.active();
        app.select_layer(bottom);
        let before = app.session().revision();
        let pixel = Rgba {
            r: 9,
            g: 8,
            b: 7,
            a: 255,
        };
        import_with(&mut app, &platform, opened("mark.png", layer_png(pixel)));
        let ids: Vec<_> = app.session().document().layer_ids().collect();
        let imported = app.active();
        assert_eq!(ids, vec![bottom, imported, top]);
        assert_eq!(
            app.session().document().layer_name(imported).unwrap(),
            "mark"
        );
        assert_eq!(
            app.session().document().pixel(imported, 0, 0).unwrap(),
            Some(pixel)
        );
        assert_eq!(
            app.session().document().pixel(imported, 1, 0).unwrap(),
            Some(Rgba::TRANSPARENT)
        );
        assert_eq!(
            app.session().document().pixel(bottom, 0, 0).unwrap(),
            bottom_pixel
        );
        assert_eq!(app.file_name(), file_name);
        assert_ne!(app.session().revision(), before);
        assert!(app.unsaved());
        assert_eq!(platform.binds(), 1);

        app.undo();
        assert_eq!(
            app.session().document().layer_ids().collect::<Vec<_>>(),
            vec![bottom, top]
        );
        assert_eq!(app.file_name(), file_name);
    }

    #[test]
    fn a_cancelled_import_clears_status_and_keeps_the_document() {
        let (mut app, platform) = app();
        app.rename_layer(app.active(), String::new());
        assert_eq!(app.status(), DocumentError::EmptyName.to_string());
        let revision = app.session().revision();
        let ids: Vec<_> = app.session().document().layer_ids().collect();
        let pixels = current(&app);
        let selection = app.session().selection().clone();
        import_with(&mut app, &platform, FileEvent::Cancelled);
        assert!(app.status().is_empty());
        assert_eq!(app.session().revision(), revision);
        assert_eq!(
            app.session().document().layer_ids().collect::<Vec<_>>(),
            ids
        );
        assert_eq!(current(&app), pixels);
        assert_eq!(app.session().selection(), &selection);
    }

    #[test]
    fn a_malformed_import_sets_status_and_leaves_the_document() {
        let (mut app, platform) = app();
        app.select_all();
        let revision = app.session().revision();
        let ids: Vec<_> = app.session().document().layer_ids().collect();
        let selection = app.session().selection().clone();
        import_with(
            &mut app,
            &platform,
            opened("bad.png", b"not a png".to_vec()),
        );
        assert_eq!(
            app.status(),
            format!("could not import bad.png: {}", PngError::MalformedBytes)
        );
        assert_eq!(app.session().revision(), revision);
        assert_eq!(
            app.session().document().layer_ids().collect::<Vec<_>>(),
            ids
        );
        assert_eq!(app.session().selection(), &selection);
    }

    #[test]
    fn import_does_not_bind_a_project() {
        let (mut app, platform) = app();
        open_with(&mut app, &platform, opened("photo.png", photo_png()));
        assert_eq!(platform.binds(), 2);
        let file_name = app.file_name().to_string();
        let project_name = app.project_name().map(str::to_string);
        import_with(
            &mut app,
            &platform,
            opened(
                "mark.png",
                layer_png(Rgba {
                    r: 1,
                    g: 2,
                    b: 3,
                    a: 255,
                }),
            ),
        );
        assert_eq!(platform.binds(), 2);
        assert_eq!(app.file_name(), file_name);
        assert_eq!(app.project_name(), project_name.as_deref());
    }

    fn overlay_pixel(app: &LascauxApp, x: u32, y: u32) -> [u8; 4] {
        let overlay = app
            .canvas_overlay(app.document_id.expect("a document is open"))
            .expect("the preview is on the canvas");
        let width = app.session().document().width() as usize;
        overlay.pixels[(y as usize) * width + (x as usize)]
    }

    fn colored_png(width: u32, height: u32, pixel: Rgba) -> Vec<u8> {
        let mut document = Document::new(width, height).unwrap();
        let id = document.layer_ids().next().unwrap();
        for y in 0..height {
            for x in 0..width {
                document.set_pixel(id, x, y, pixel).unwrap();
            }
        }
        png_bytes(&document).unwrap()
    }

    fn begin_generation(
        app: &mut LascauxApp,
        platform: &FakePlatform,
        prompt: &str,
    ) -> (GenerationRequest, GenerationReply) {
        app.open_generate();
        app.generate.prompt = prompt.to_string();
        let revision = app.session().revision();
        let pixels = current(app);
        app.submit_generation();
        assert_eq!(app.session().revision(), revision);
        assert_eq!(current(app), pixels);
        assert_eq!(app.generate.note, "Generating…");
        platform.take_generation()
    }

    fn finish_generation(app: &mut LascauxApp, reply: GenerationReply, png: Vec<u8>) {
        reply.succeed(png);
        app.receive_generation();
    }

    #[test]
    fn generation_inserts_one_layer_and_undo_does_not_generate_again() {
        let (mut app, platform) = app();
        frame_uploads(&mut app);
        let bottom = app.active();
        let color = Rgba {
            r: 9,
            g: 8,
            b: 7,
            a: 255,
        };
        let (request, reply) = begin_generation(&mut app, &platform, "  red   circle ");
        assert!(request.reference_png.is_none());
        assert_eq!((request.width, request.height), (4, 4));
        assert_eq!(
            platform.generation_route(),
            ("test".to_string(), "test-image".to_string())
        );
        assert_eq!(platform.generation_count(), 0);
        let revision = app.session().revision();
        let saved_before = project_bytes(app.session().document()).unwrap();
        finish_generation(&mut app, reply, colored_png(1, 1, color));
        assert_eq!(app.generate.note, "Preview ready.");
        assert_eq!(app.session().document().layer_ids().count(), 1);
        assert_eq!(app.session().revision(), revision);
        assert!(!app.unsaved());
        assert_eq!(overlay_pixel(&app, 0, 0), [9, 8, 7, 255]);
        assert_eq!(overlay_pixel(&app, 1, 0), [9, 8, 7, 255]);
        assert!(app.canvas_overlay(app.document_id.unwrap()).is_some());
        assert_eq!(app.generate.note, "Preview ready.");
        assert_eq!(
            project_bytes(app.session().document()).unwrap(),
            saved_before
        );
        app.undo();
        assert_eq!(app.session().revision(), revision);
        assert_eq!(app.generate.note, "Preview ready.");
        assert_eq!(platform.generation_count(), 0);

        app.apply_preview();
        let inserted = app.active();
        assert_ne!(inserted, bottom);
        assert_eq!(
            app.session().document().layer_name(inserted).unwrap(),
            "red circle"
        );
        assert_eq!(
            app.session().document().pixel(inserted, 0, 0).unwrap(),
            Some(color)
        );
        assert_eq!(
            app.session().document().opacity(inserted).unwrap().value(),
            1.0
        );
        assert_ne!(app.generate.note, "Preview ready.");
        assert_eq!(app.generate.note, "Inserted a layer.");
        let saved = project_bytes(app.session().document()).unwrap();
        let opened = document_from_project(&saved).unwrap();
        let opened_id = opened.layer_ids().last().unwrap();
        assert_eq!(opened.layer_name(opened_id).unwrap(), "red circle");
        assert_eq!(opened.pixel(opened_id, 0, 0).unwrap(), Some(color));

        app.undo();
        assert!(
            app.session()
                .document()
                .layer_ids()
                .all(|id| id != inserted)
        );
        assert_eq!(platform.generation_count(), 0);
        app.redo();
        assert_eq!(
            app.session().document().pixel(inserted, 0, 0).unwrap(),
            Some(color)
        );
        assert_eq!(platform.generation_count(), 0);

        let second = Rgba {
            r: 1,
            g: 2,
            b: 3,
            a: 255,
        };
        let (_request, reply) = begin_generation(&mut app, &platform, "blue square");
        finish_generation(&mut app, reply, colored_png(1, 1, second));
        assert_eq!(app.generate.note, "Preview ready.");
        assert_eq!(
            app.session().document().pixel(inserted, 0, 0).unwrap(),
            Some(color)
        );
        app.apply_preview();
        assert_eq!(
            app.session().document().pixel(app.active(), 0, 0).unwrap(),
            Some(second)
        );
        assert_ne!(app.active(), inserted);
    }

    #[test]
    fn a_scripted_preview_is_not_part_of_the_document_until_apply() {
        let (mut app, platform) = app();
        let id = app.document_id.unwrap();
        let revision = app.session().revision();
        let pixels = current(&app);
        let project = project_bytes(app.session().document()).unwrap();
        let exported = png_bytes(app.session().document()).unwrap();
        let (_request, reply) = begin_generation(&mut app, &platform, "soft green");
        finish_generation(
            &mut app,
            reply,
            colored_png(
                1,
                1,
                Rgba {
                    r: 0,
                    g: 200,
                    b: 0,
                    a: 255,
                },
            ),
        );
        assert_eq!(app.generate.note, "Preview ready.");
        assert_eq!(current(&app), pixels);
        assert_eq!(app.session().revision(), revision);
        assert!(!app.unsaved());
        app.set_preview_visible(false);
        assert!(app.canvas_overlay(id).is_none());
        app.set_preview_opacity(0.4);
        app.set_preview_visible(true);
        assert_eq!(current(&app), pixels);
        assert_eq!(app.session().revision(), revision);
        assert!((app.canvas_overlay(id).unwrap().opacity - 0.4).abs() < f32::EPSILON);

        app.generate.open = false;
        assert!(app.canvas_overlay(id).is_none());
        assert_eq!(app.generate.note, "Preview ready.");
        app.generate.open = true;
        assert!(app.canvas_overlay(id).is_some());

        app.generate.prompt = "another".to_string();
        app.submit_generation();
        assert_eq!(platform.generation_count(), 0);
        assert_eq!(app.generate.note, "Preview ready.");

        let _ = frame_text(&mut app);
        let painted = frame_text(&mut app);
        assert!(
            painted.contains("Apply as Layer"),
            "open={} {painted}",
            app.generate.open
        );
        assert!(painted.contains("Show Preview"), "{painted}");
        assert!(painted.contains("Discard"), "{painted}");
        assert!(painted.contains("soft green"), "{painted}");
        assert!(painted.contains("Opacity"), "{painted}");

        app.export();
        let (_name, bytes, _reply) = platform.take_export();
        assert_eq!(bytes, exported);
        app.save(false);
        let (_save, bytes) = platform.take_save();
        assert_eq!(bytes, project);
        let studio = app.encode_studio().unwrap();
        let stored: Vec<u8> = studio
            .blobs
            .iter()
            .flat_map(|(_, bytes)| bytes.iter().copied())
            .collect();
        assert!(
            !stored.windows(4).any(|pixel| pixel == [0, 200, 0, 255]),
            "the studio snapshot includes the uncommitted preview"
        );

        app.apply_preview();
        assert_ne!(app.generate.note, "Preview ready.");
        assert!(app.unsaved());
        assert_eq!(
            app.session()
                .document()
                .opacity(app.active())
                .unwrap()
                .value(),
            0.4
        );
        assert_eq!(app.session().document().layer_ids().count(), 2);
        app.undo();
        assert_eq!(app.session().revision(), revision);
        assert_eq!(current(&app), pixels);
        assert_eq!(platform.generation_count(), 0);

        let (_request, reply) = begin_generation(&mut app, &platform, "discard me");
        finish_generation(
            &mut app,
            reply,
            colored_png(
                1,
                1,
                Rgba {
                    r: 1,
                    g: 2,
                    b: 3,
                    a: 255,
                },
            ),
        );
        app.discard_preview();
        assert_ne!(app.generate.note, "Preview ready.");
        assert_eq!(app.generate.note, "Discarded the preview.");
        assert_eq!(current(&app), pixels);
        assert_eq!(app.session().revision(), revision);

        let (_request, reply) = begin_generation(&mut app, &platform, "goes away");
        finish_generation(
            &mut app,
            reply,
            colored_png(
                1,
                1,
                Rgba {
                    r: 4,
                    g: 5,
                    b: 6,
                    a: 255,
                },
            ),
        );
        app.close_document();
        assert_ne!(app.generate.note, "Preview ready.");
        assert!(app.document_id.is_none());
        assert!(app.status().contains("no longer open"));
    }

    #[test]
    fn a_returned_image_covers_the_canvas() {
        let (mut app, platform) = app();
        let (_request, reply) = begin_generation(&mut app, &platform, "wide");
        let mut source = Document::new(8, 8).unwrap();
        let source_id = source.layer_ids().next().unwrap();
        let near = Rgba {
            r: 4,
            g: 5,
            b: 6,
            a: 255,
        };
        let far = Rgba {
            r: 7,
            g: 8,
            b: 9,
            a: 255,
        };
        source.set_pixel(source_id, 0, 0, near).unwrap();
        source.set_pixel(source_id, 6, 6, far).unwrap();
        finish_generation(&mut app, reply, png_bytes(&source).unwrap());
        assert_eq!(overlay_pixel(&app, 0, 0), [near.r, near.g, near.b, near.a]);
        assert_eq!(overlay_pixel(&app, 3, 3), [far.r, far.g, far.b, far.a]);
        assert_eq!(app.session().document().layer_ids().count(), 1);
        app.apply_preview();
        let inserted = app.active();
        assert_eq!(app.session().document().width(), 4);
        assert_eq!(app.session().document().height(), 4);
        assert_eq!(
            app.session().document().pixel(inserted, 0, 0).unwrap(),
            Some(near)
        );
        assert_eq!(
            app.session().document().pixel(inserted, 3, 3).unwrap(),
            Some(far)
        );
    }

    #[test]
    fn a_result_during_a_stroke_waits_and_both_steps_undo() {
        let (mut app, platform) = placed_app();
        press(&mut app, egui::Key::B, egui::Modifiers::NONE);
        let from = placement(&app).1.rect.center();
        let to = from + egui::vec2(40.0, 12.0);
        send(&mut app, vec![egui::Event::PointerMoved(from)]);
        send(&mut app, vec![button(from, true)]);
        send(&mut app, vec![egui::Event::PointerMoved(to)]);
        assert!(app.painting.is_drawing());
        let snapshot = app.session().document().composite_rgba8();
        let (_request, reply) = begin_generation(&mut app, &platform, "during the stroke");
        finish_generation(
            &mut app,
            reply,
            colored_png(
                1,
                1,
                Rgba {
                    r: 9,
                    g: 1,
                    b: 1,
                    a: 255,
                },
            ),
        );
        assert!(app.painting.is_drawing());
        assert_eq!(app.session().document().layer_ids().count(), 1);
        assert_eq!(app.session().document().composite_rgba8(), snapshot);
        assert_eq!(
            app.generate.note,
            "The image will be ready to review when the current edit finishes."
        );
        send(&mut app, vec![button(to, false)]);
        assert!(!app.painting.is_drawing());
        assert_eq!(app.session().document().layer_ids().count(), 1);
        assert_eq!(app.generate.note, "Preview ready.");
        app.apply_preview();
        assert_eq!(app.session().document().layer_ids().count(), 2);
        assert_eq!(app.generate.note, "Inserted a layer.");
        app.undo();
        assert_eq!(app.session().document().layer_ids().count(), 1);
        assert_ne!(app.session().document().composite_rgba8(), snapshot);
        app.undo();
        assert_eq!(app.session().document().composite_rgba8(), snapshot);
    }

    #[test]
    fn a_result_during_a_marquee_waits_until_the_selection_ends() {
        let (mut app, platform) = placed_app();
        press(&mut app, egui::Key::M, egui::Modifiers::NONE);
        let from = placement(&app).1.rect.center();
        let to = from + egui::vec2(30.0, 20.0);
        send(&mut app, vec![egui::Event::PointerMoved(from)]);
        send(&mut app, vec![button(from, true)]);
        send(&mut app, vec![egui::Event::PointerMoved(to)]);
        assert!(app.selecting.is_gesturing());
        let (_request, reply) = begin_generation(&mut app, &platform, "during the marquee");
        finish_generation(
            &mut app,
            reply,
            colored_png(
                1,
                1,
                Rgba {
                    r: 4,
                    g: 0,
                    b: 0,
                    a: 255,
                },
            ),
        );
        assert!(app.selecting.is_gesturing());
        assert_eq!(app.session().document().layer_ids().count(), 1);
        send(&mut app, vec![button(to, false)]);
        assert!(!app.selecting.is_gesturing());
        assert_eq!(app.session().document().layer_ids().count(), 1);
        assert_eq!(app.generate.note, "Preview ready.");
        assert!(matches!(app.session().selection(), Selection::Active(_)));
        app.apply_preview();
        assert_eq!(app.session().document().layer_ids().count(), 2);
        app.undo();
        assert_eq!(app.session().document().layer_ids().count(), 1);
        assert!(matches!(app.session().selection(), Selection::Active(_)));
        app.undo();
        assert!(matches!(app.session().selection(), Selection::Inactive));
    }

    #[test]
    fn a_result_during_a_dialog_waits_until_the_dialog_closes() {
        let (mut app, platform) = app();
        let (_request, reply) = begin_generation(&mut app, &platform, "during the dialog");
        app.open_resize();
        let revision = app.session().revision();
        finish_generation(
            &mut app,
            reply,
            colored_png(
                1,
                1,
                Rgba {
                    r: 3,
                    g: 2,
                    b: 1,
                    a: 255,
                },
            ),
        );
        assert_eq!(app.session().revision(), revision);
        assert_eq!(app.session().document().layer_ids().count(), 1);
        app.cancel_resize_or_blur();
        frame_uploads(&mut app);
        assert_eq!(app.session().document().layer_ids().count(), 1);
        assert_eq!(app.generate.note, "Preview ready.");
        app.apply_preview();
        assert_eq!(app.session().document().layer_ids().count(), 2);
        assert_eq!(app.generate.note, "Inserted a layer.");
    }

    #[test]
    fn edits_during_generation_stay_and_a_stale_result_does_not() {
        let (mut app, platform) = app();
        let target = app.active();
        let (_request, reply) = begin_generation(&mut app, &platform, "keep edits");
        app.add_layer();
        let added = app.active();
        app.execute(Command::Resize {
            width: 6,
            height: 5,
        });
        let color = Rgba {
            r: 12,
            g: 0,
            b: 0,
            a: 255,
        };
        finish_generation(&mut app, reply, colored_png(1, 1, color));
        assert_eq!(app.session().document().width(), 6);
        assert!(app.session().document().layer_ids().any(|id| id == added));
        assert!(app.generate.note.contains("canvas size"));
        let revision = app.session().revision();
        app.apply_preview();
        assert_eq!(app.session().revision(), revision);
        assert!(app.generate.note.contains("canvas size"));
        assert!(app.session().document().layer_ids().any(|id| id == target));
    }

    #[test]
    fn a_result_lands_on_the_document_that_started_it() {
        let (mut app, platform) = app();
        let original = app.document_id.unwrap();
        let (_request, reply) = begin_generation(&mut app, &platform, "stale");
        app.install(Document::new(2, 2).unwrap(), "other.png".to_string(), false);
        let revision = app.session().revision();
        let color = Rgba {
            r: 12,
            g: 0,
            b: 0,
            a: 255,
        };
        finish_generation(&mut app, reply, colored_png(1, 1, color));
        assert_eq!(app.session().revision(), revision);
        assert_eq!(app.session().document().layer_ids().count(), 1);
        assert_eq!(app.file_name(), "other.png");
        assert!(app.canvas_overlay(app.document_id.unwrap()).is_none());
        assert_eq!(app.generate.note, "Preview ready.");
        app.switch_to(original);
        assert_eq!(app.session().document().layer_ids().count(), 1);
        assert!(app.canvas_overlay(original).is_some());
        app.apply_preview();
        assert_eq!(app.session().document().layer_ids().count(), 2);
        assert_eq!(app.generate.note, "Inserted a layer.");
        assert_eq!(
            app.session().document().pixel(app.active(), 0, 0).unwrap(),
            Some(color)
        );
        let other = app.studio.documents().find(|id| *id != original).unwrap();
        app.switch_to(other);
        assert_eq!(app.session().document().layer_ids().count(), 1);
    }

    #[test]
    fn a_result_for_a_closed_document_is_discarded() {
        let (mut app, platform) = app();
        let (_request, reply) = begin_generation(&mut app, &platform, "stale");
        app.close_document();
        let color = Rgba {
            r: 12,
            g: 0,
            b: 0,
            a: 255,
        };
        finish_generation(&mut app, reply, colored_png(1, 1, color));
        assert!(app.document_id.is_none());
        assert!(app.status().contains("no longer open"));
    }

    #[test]
    fn each_document_keeps_its_history_and_view_until_close() {
        let (mut app, platform) = placed_app();
        let wide = app.document_id.unwrap();
        let (_, screen) = placement(&app);
        pinch(&mut app, screen.rect.center(), 0.5);
        let zoomed = placement(&app).0;
        app.rotate();
        let edited = current(&app);

        app.new_document();
        set_new_size(&mut app, "5", "2");
        app.create_document();
        let created = app.document_id.unwrap();
        assert_ne!(created, wide);
        assert!(app.studio.is_open(wide));
        assert_eq!(current(&app), snapshot(&Document::new(5, 2).unwrap()));
        app.undo();
        assert_eq!(app.status(), EngineError::EmptyHistory.to_string());

        app.switch_to(wide);
        assert_eq!(current(&app), edited);
        assert_eq!(placement(&app).0, zoomed);
        app.switch_to(created);
        let blocked = close_requested_frame(&mut app);
        assert!(
            blocked
                .commands
                .contains(&egui::ViewportCommand::CancelClose)
        );
        assert!(matches!(app.modal, Modal::ConfirmDiscard(Discard::Close)));
        app.close_modal();
        app.switch_to(wide);
        app.undo();
        assert_ne!(current(&app), edited);

        open_with(&mut app, &platform, opened("photo.png", photo_png()));
        let photo_id = app.document_id.unwrap();
        assert_eq!(app.file_name(), "photo.png");
        assert!(app.studio.is_open(wide));
        assert!(app.studio.is_open(created));

        app.close_document();
        assert!(!app.studio.is_open(photo_id));
        assert!(app.studio.is_open(wide));
        assert!(app.studio.is_open(created));
        app.switch_to(wide);
        assert_eq!(app.file_name(), "wide.png");

        app.rotate();
        app.close_document();
        assert!(matches!(
            app.modal,
            Modal::ConfirmDiscard(Discard::CloseDocument(_))
        ));
        assert!(app.studio.is_open(wide));
        app.close_modal();
        assert!(app.studio.is_open(wide));
        app.close_document();
        app.confirm_discard();
        assert!(!app.studio.is_open(wide));
        assert!(app.studio.is_open(created));
    }

    #[test]
    fn a_dialog_stays_with_the_document_on_screen() {
        let (mut app, _platform) = app();
        let first = app.document_id.unwrap();
        app.install(Document::new(3, 3).unwrap(), "other.png".to_string(), false);
        let other = app.document_id.unwrap();
        app.switch_to(first);
        app.open_resize();
        app.switch_to(other);
        assert_eq!(app.document_id, Some(first));
        assert!(matches!(app.modal, Modal::Resize { .. }));
        app.close_document();
        assert_eq!(app.document_id, Some(first));
        assert!(matches!(app.modal, Modal::Resize { .. }));
    }

    #[test]
    fn deleting_the_target_layer_discards_the_image() {
        let (mut app, platform) = app();
        app.add_layer();
        let top = app.active();
        let bottom = app.session().document().layer_ids().next().unwrap();
        app.select_layer(bottom);
        let (_request, reply) = begin_generation(&mut app, &platform, "gone");
        app.delete_layer();
        let revision = app.session().revision();
        finish_generation(
            &mut app,
            reply,
            colored_png(
                1,
                1,
                Rgba {
                    r: 1,
                    g: 1,
                    b: 1,
                    a: 255,
                },
            ),
        );
        assert_eq!(app.session().revision(), revision);
        assert_eq!(
            app.session().document().layer_ids().collect::<Vec<_>>(),
            vec![top]
        );
        assert!(app.status().contains("target layer"));
        app.apply_preview();
        assert_eq!(
            app.session().document().layer_ids().collect::<Vec<_>>(),
            vec![top]
        );
        assert!(app.generate.note.contains("target layer"));
    }

    #[test]
    fn cancel_failure_and_a_bad_image_leave_history_alone() {
        let (mut app, platform) = app();
        app.add_layer();
        let revision = app.session().revision();
        let layers = app.session().document().layer_ids().count();
        let (_request, reply) = begin_generation(&mut app, &platform, "cancel me");
        app.cancel_generation();
        assert_eq!(
            app.generate.note,
            "Generation cancelled. The image service may still finish this request and charge for it."
        );
        reply.succeed(colored_png(
            1,
            1,
            Rgba {
                r: 9,
                g: 9,
                b: 9,
                a: 255,
            },
        ));
        app.receive_generation();
        assert_eq!(app.session().revision(), revision);
        assert_eq!(app.session().document().layer_ids().count(), layers);

        let (_request, reply) = begin_generation(&mut app, &platform, "bad service");
        reply.fail("the image service rejected the request");
        app.receive_generation();
        assert_eq!(app.session().revision(), revision);
        assert_eq!(app.status(), "the image service rejected the request");

        let (_request, reply) = begin_generation(&mut app, &platform, "bad bytes");
        reply.succeed(b"not a png".to_vec());
        app.receive_generation();
        assert_eq!(app.session().revision(), revision);
        assert_eq!(app.session().document().layer_ids().count(), layers);
        app.undo();
        assert_eq!(app.session().document().layer_ids().count(), 1);
    }

    #[test]
    fn a_cancelled_request_blocks_another_until_the_worker_returns() {
        let (mut app, platform) = app();
        let revision = app.session().revision();
        let layers = app.session().document().layer_ids().count();
        let (_request, reply) = begin_generation(&mut app, &platform, "first");
        app.cancel_generation();
        app.cancel_generation();
        app.generate.prompt = "second".to_string();
        app.submit_generation();
        assert_eq!(platform.generation_count(), 0);
        app.submit_generation();
        assert_eq!(platform.generation_count(), 0);
        assert_eq!(app.session().revision(), revision);
        reply.fail("generation was cancelled");
        app.receive_generation();
        assert_eq!(app.session().revision(), revision);
        assert_eq!(app.session().document().layer_ids().count(), layers);
        assert_eq!(app.status(), "");
        assert!(app.generate.note.contains("charge"));

        let (_request, reply) = begin_generation(&mut app, &platform, "second");
        app.cancel_generation();
        app.generate.prompt = "third".to_string();
        app.submit_generation();
        assert_eq!(platform.generation_count(), 0);
        reply.succeed(colored_png(
            1,
            1,
            Rgba {
                r: 9,
                g: 9,
                b: 9,
                a: 255,
            },
        ));
        app.receive_generation();
        assert_eq!(app.session().revision(), revision);
        assert_eq!(app.session().document().layer_ids().count(), layers);

        let (_request, reply) = begin_generation(&mut app, &platform, "third");
        finish_generation(
            &mut app,
            reply,
            colored_png(
                1,
                1,
                Rgba {
                    r: 1,
                    g: 2,
                    b: 3,
                    a: 255,
                },
            ),
        );
        assert_eq!(app.session().document().layer_ids().count(), layers);
        assert_eq!(app.generate.note, "Preview ready.");
        app.apply_preview();
        assert_eq!(app.session().document().layer_ids().count(), layers + 1);
        assert_eq!(
            app.session().document().layer_name(app.active()).unwrap(),
            "third"
        );
        app.undo();
        assert_eq!(app.session().revision(), revision);
        assert_eq!(app.session().document().layer_ids().count(), layers);
    }

    #[test]
    fn a_held_image_can_be_cancelled_before_another_request_starts() {
        let (mut app, platform) = placed_app();
        press(&mut app, egui::Key::B, egui::Modifiers::NONE);
        let from = placement(&app).1.rect.center();
        let to = from + egui::vec2(24.0, 8.0);
        send(&mut app, vec![egui::Event::PointerMoved(from)]);
        send(&mut app, vec![button(from, true)]);
        send(&mut app, vec![egui::Event::PointerMoved(to)]);
        assert!(app.painting.is_drawing());
        let revision = app.session().revision();
        let (_request, reply) = begin_generation(&mut app, &platform, "held");
        finish_generation(
            &mut app,
            reply,
            colored_png(
                1,
                1,
                Rgba {
                    r: 8,
                    g: 0,
                    b: 0,
                    a: 255,
                },
            ),
        );
        assert!(app.painting.is_drawing());
        assert_eq!(app.session().revision(), revision);
        app.cancel_generation();
        assert_eq!(
            app.generate.note,
            "Generation cancelled. The image will not be inserted."
        );
        app.generate.prompt = "after held".to_string();
        app.submit_generation();
        assert_eq!(platform.generation_count(), 1);
        let (_request, reply) = platform.take_generation();
        send(&mut app, vec![button(to, false)]);
        assert!(!app.painting.is_drawing());
        assert_eq!(app.session().document().layer_ids().count(), 1);
        reply.succeed(colored_png(
            1,
            1,
            Rgba {
                r: 0,
                g: 8,
                b: 0,
                a: 255,
            },
        ));
        app.receive_generation();
        assert_eq!(app.generate.note, "Preview ready.");
        assert_eq!(app.session().document().layer_ids().count(), 1);
        app.apply_preview();
        assert_eq!(
            app.session().document().layer_name(app.active()).unwrap(),
            "after held"
        );
        assert_eq!(app.session().document().layer_ids().count(), 2);
    }

    #[test]
    fn the_reference_is_the_canvas_from_when_generation_started() {
        let (mut app, platform) = app();
        let original = png_bytes(app.session().document()).unwrap();
        app.open_generate();
        app.generate.prompt = "from the canvas".to_string();
        app.generate.reference = true;
        app.submit_generation();
        let (request, reply) = platform.take_generation();
        assert_eq!(request.reference_png.as_deref(), Some(original.as_slice()));
        let id = app.active();
        app.execute(Command::SetLayerOpacity { id, opacity: 0.5 });
        let changed = png_bytes(app.session().document()).unwrap();
        assert_ne!(changed, original);
        finish_generation(
            &mut app,
            reply,
            colored_png(
                1,
                1,
                Rgba {
                    r: 4,
                    g: 0,
                    b: 0,
                    a: 255,
                },
            ),
        );
        assert_eq!(platform.generation_count(), 0);
        assert_eq!(app.session().document().layer_ids().count(), 1);
        assert_eq!(app.generate.note, "Preview ready.");
    }

    fn filled(width: u32, height: u32, pixel: Rgba) -> Document {
        let mut document = Document::new(width, height).unwrap();
        let id = document.layer_ids().next().unwrap();
        for y in 0..height {
            for x in 0..width {
                document.set_pixel(id, x, y, pixel).unwrap();
            }
        }
        document
    }

    fn composite_pixel(bytes: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let index = (y * width + x) as usize * 4;
        [
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ]
    }

    fn active_mask(app: &LascauxApp) -> lascaux_engine::CoverageMask {
        match app.session().selection() {
            Selection::Active(mask) => mask.clone(),
            Selection::Inactive => panic!("selection is inactive"),
        }
    }

    #[test]
    fn an_inactive_selection_and_select_all_leave_the_raster_unchanged() {
        let (mut app, platform) = app();
        let color = Rgba {
            r: 9,
            g: 8,
            b: 7,
            a: 255,
        };
        let png = colored_png(1, 1, color);
        assert_eq!(app.generation_scope_label(), "Entire canvas");
        let (_request, reply) = begin_generation(&mut app, &platform, "whole");
        finish_generation(&mut app, reply, png.clone());
        assert_eq!(app.generation_scope_label(), "Entire canvas");
        let mut unmasked = Vec::new();
        for y in 0..4 {
            for x in 0..4 {
                unmasked.push(overlay_pixel(&app, x, y));
            }
        }
        assert!(unmasked.iter().all(|pixel| *pixel == [9, 8, 7, 255]));
        app.discard_preview();

        app.select_all();
        assert_eq!(app.generation_scope_label(), "Entire canvas");
        let (_request, reply) = begin_generation(&mut app, &platform, "whole");
        assert!(app.captured_mask_allocation().is_none());
        finish_generation(&mut app, reply, png.clone());
        for y in 0..4 {
            for x in 0..4 {
                assert_eq!(overlay_pixel(&app, x, y), [9, 8, 7, 255]);
            }
        }
        app.discard_preview();

        app.execute(Command::SelectRectangle {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
            mode: SelectionMode::Replace,
        });
        assert_eq!(app.generation_scope_label(), "Entire canvas");
        let (_request, reply) = begin_generation(&mut app, &platform, "whole");
        assert!(app.captured_mask_allocation().is_none());
        finish_generation(&mut app, reply, png);
        for y in 0..4 {
            for x in 0..4 {
                assert_eq!(overlay_pixel(&app, x, y), unmasked[(y * 4 + x) as usize]);
            }
        }
        let selection = app.session().selection().clone();
        app.apply_preview();
        let inserted = app.active();
        for y in 0..4 {
            for x in 0..4 {
                assert_eq!(
                    app.session().document().pixel(inserted, x, y).unwrap(),
                    Some(color)
                );
            }
        }
        assert_eq!(app.session().selection(), &selection);
        app.undo();
        assert_eq!(app.session().document().layer_ids().count(), 1);
        assert_eq!(app.session().selection(), &selection);
        assert_eq!(platform.generation_count(), 0);
        app.redo();
        assert_eq!(
            app.session().document().pixel(inserted, 3, 3).unwrap(),
            Some(color)
        );
        assert_eq!(platform.generation_count(), 0);
    }

    #[test]
    fn a_captured_selection_keeps_outside_pixels_identical_after_apply() {
        let (mut app, platform) = app();
        let background = Rgba {
            r: 20,
            g: 30,
            b: 40,
            a: 255,
        };
        let generated = Rgba {
            r: 200,
            g: 10,
            b: 10,
            a: 255,
        };
        app.install(filled(4, 4, background), "solid.png".into(), false);
        app.execute(Command::SelectRectangle {
            x: 0,
            y: 0,
            width: 2,
            height: 4,
            mode: SelectionMode::Replace,
        });
        let captured = active_mask(&app);
        assert_eq!(captured.coverage(0, 0), 255);
        assert_eq!(captured.coverage(2, 0), 0);
        let allocation = captured.allocation();
        app.generate.reference = true;
        let full_png = png_bytes(app.session().document()).unwrap();
        let (request, reply) = begin_generation(&mut app, &platform, "left half");
        assert_eq!(request.reference_png.as_deref(), Some(full_png.as_slice()));
        assert_eq!((request.width, request.height), (4, 4));
        assert_eq!(app.captured_mask_allocation(), Some(allocation));
        assert_eq!(app.generation_scope_label(), "Current selection");
        app.select_all();
        assert_ne!(active_mask(&app).allocation(), allocation);
        assert_eq!(app.captured_mask_allocation(), Some(allocation));
        assert_eq!(app.generation_scope_label(), "Current selection");
        finish_generation(&mut app, reply, colored_png(1, 1, generated));
        assert!(app.captured_mask_allocation().is_none());
        assert!(matches!(app.session().selection(), Selection::Active(_)));
        assert_eq!(active_mask(&app).coverage(2, 0), 255);
        for y in 0..4 {
            for x in 0..4 {
                let alpha = if captured.coverage(x, y) == 255 {
                    255
                } else {
                    0
                };
                assert_eq!(
                    overlay_pixel(&app, x, y),
                    [generated.r, generated.g, generated.b, alpha],
                    "pixel {x},{y} follows the captured mask, not the selection now"
                );
            }
        }
        let mut masked = Vec::new();
        for y in 0..4 {
            for x in 0..4 {
                masked.push(overlay_pixel(&app, x, y));
            }
        }
        app.deselect();
        assert!(matches!(app.session().selection(), Selection::Inactive));
        assert_eq!(app.generation_scope_label(), "Current selection");
        for (index, pixel) in masked.iter().enumerate() {
            let x = (index % 4) as u32;
            let y = (index / 4) as u32;
            assert_eq!(overlay_pixel(&app, x, y), *pixel);
        }
        let _ = frame_text(&mut app);
        let painted = frame_text(&mut app);
        assert!(
            painted.contains("Current selection"),
            "the panel keeps the captured scope: {painted}"
        );
        assert!(
            !painted.contains("Entire canvas"),
            "a cleared selection does not expand the label: {painted}"
        );

        app.set_preview_opacity(0.5);
        let id = app.document_id.unwrap();
        let overlay = app.canvas_overlay(id).unwrap();
        let expected = app
            .session()
            .document()
            .composite_with_insert(overlay.above, overlay.pixels.as_slice(), overlay.opacity)
            .unwrap();
        let before = app.session().document().composite_rgba8();
        let bottom = app.session().document().layer_ids().next().unwrap();
        let bottom_pixel = app.session().document().pixel(bottom, 0, 0).unwrap();
        let selection = app.session().selection().clone();
        app.apply_preview();
        let inserted = app.active();
        assert_eq!(app.session().document().layer_ids().count(), 2);
        assert_eq!(app.session().document().composite_rgba8(), expected);
        assert_eq!(
            app.session().document().opacity(inserted).unwrap().value(),
            0.5
        );
        assert_eq!(
            app.session().document().pixel(bottom, 0, 0).unwrap(),
            bottom_pixel
        );
        assert_eq!(app.session().selection(), &selection);
        for y in 0..4 {
            for x in 0..4 {
                let layer = app
                    .session()
                    .document()
                    .pixel(inserted, x, y)
                    .unwrap()
                    .unwrap();
                if captured.coverage(x, y) == 0 {
                    assert_eq!(layer.a, 0, "outside pixel {x},{y} stays transparent");
                    assert_eq!(
                        composite_pixel(&app.session().document().composite_rgba8(), 4, x, y),
                        composite_pixel(&before, 4, x, y),
                        "outside pixel {x},{y} matches the document from before apply"
                    );
                } else {
                    assert_eq!(layer.a, 255);
                    assert_eq!([layer.r, layer.g, layer.b], [200, 10, 10]);
                }
            }
        }
        app.undo();
        assert_eq!(app.session().document().layer_ids().count(), 1);
        assert_eq!(app.session().document().composite_rgba8(), before);
        assert_eq!(app.session().selection(), &selection);
        assert_eq!(platform.generation_count(), 0);
        app.redo();
        assert_eq!(app.session().document().composite_rgba8(), expected);
        assert_eq!(app.session().selection(), &selection);
        assert_eq!(platform.generation_count(), 0);
    }

    #[test]
    fn a_lasso_and_an_inverse_keep_unselected_pixels_identical() {
        let (mut app, platform) = app();
        let background = Rgba {
            r: 5,
            g: 6,
            b: 7,
            a: 255,
        };
        let generated = Rgba {
            r: 1,
            g: 2,
            b: 3,
            a: 255,
        };
        app.install(filled(4, 4, background), "solid.png".into(), false);
        app.execute(Command::SelectPolygon {
            points: vec![[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]],
            mode: SelectionMode::Replace,
        });
        let lasso = active_mask(&app);
        assert_eq!(lasso.coverage(0, 0), 255);
        assert_eq!(lasso.coverage(1, 1), 255);
        assert_eq!(lasso.coverage(2, 0), 0);
        assert_eq!(lasso.coverage(0, 2), 0);
        let (_request, reply) = begin_generation(&mut app, &platform, "lasso");
        finish_generation(&mut app, reply, colored_png(1, 1, generated));
        let before = app.session().document().composite_rgba8();
        let selection = app.session().selection().clone();
        app.apply_preview();
        let inserted = app.active();
        assert_eq!(app.session().selection(), &selection);
        let after = app.session().document().composite_rgba8();
        for y in 0..4 {
            for x in 0..4 {
                let layer = app
                    .session()
                    .document()
                    .pixel(inserted, x, y)
                    .unwrap()
                    .unwrap();
                if lasso.coverage(x, y) == 0 {
                    assert_eq!(layer.a, 0);
                    assert_eq!(
                        composite_pixel(&after, 4, x, y),
                        composite_pixel(&before, 4, x, y)
                    );
                } else {
                    assert_eq!(layer, generated);
                    assert_eq!(
                        composite_pixel(&after, 4, x, y),
                        [generated.r, generated.g, generated.b, generated.a]
                    );
                }
            }
        }
        app.undo();
        assert_eq!(app.session().document().composite_rgba8(), before);

        app.execute(Command::InvertSelection);
        let inverted = active_mask(&app);
        assert_eq!(inverted.coverage(0, 0), 0);
        assert_eq!(inverted.coverage(2, 0), 255);
        let (_request, reply) = begin_generation(&mut app, &platform, "inverse");
        finish_generation(&mut app, reply, colored_png(1, 1, generated));
        let before = app.session().document().composite_rgba8();
        let selection = app.session().selection().clone();
        let id = app.document_id.unwrap();
        let overlay = app.canvas_overlay(id).unwrap();
        let expected = app
            .session()
            .document()
            .composite_with_insert(overlay.above, overlay.pixels.as_slice(), overlay.opacity)
            .unwrap();
        app.apply_preview();
        assert_eq!(app.session().document().composite_rgba8(), expected);
        assert_eq!(app.session().selection(), &selection);
        let inserted = app.active();
        let after = app.session().document().composite_rgba8();
        for y in 0..4 {
            for x in 0..4 {
                if inverted.coverage(x, y) == 0 {
                    assert_eq!(
                        app.session()
                            .document()
                            .pixel(inserted, x, y)
                            .unwrap()
                            .unwrap()
                            .a,
                        0
                    );
                    assert_eq!(
                        composite_pixel(&after, 4, x, y),
                        composite_pixel(&before, 4, x, y),
                        "pixel {x},{y} outside the inverted selection"
                    );
                }
            }
        }
        app.undo();
        assert_eq!(app.session().document().layer_ids().count(), 1);
        assert_eq!(app.session().selection(), &selection);
        app.redo();
        assert_eq!(app.session().document().composite_rgba8(), expected);
        assert_eq!(platform.generation_count(), 0);
    }

    #[test]
    fn an_empty_selection_disables_generate_and_does_not_call_the_provider() {
        let (mut app, platform) = app();
        let revision = app.session().revision();
        let pixels = current(&app);
        app.open_generate();
        app.generate.prompt = "blocked".to_string();
        frame_uploads(&mut app);
        let _ = frame_text(&mut app);
        let open = frame_text(&mut app);
        assert!(open.contains("Entire canvas"), "{open}");
        assert!(!open.contains("The selection is empty."), "{open}");
        let enabled = *label_centers(&mut app, "Generate")
            .iter()
            .max_by(|left, right| left.y.total_cmp(&right.y))
            .expect("the Generate button is painted");
        click(&mut app, enabled, egui::Modifiers::NONE);
        assert_eq!(platform.generation_count(), 1);
        app.cancel_generation();
        let (_request, reply) = platform.take_generation();
        reply.fail("generation was cancelled");
        app.receive_generation();
        assert_eq!(platform.generation_count(), 0);

        app.execute(Command::SelectRectangle {
            x: 100,
            y: 100,
            width: 2,
            height: 2,
            mode: SelectionMode::Replace,
        });
        assert!(app.selection_blocks_generation());
        assert_eq!(app.generation_scope_label(), "Current selection");
        let _ = frame_text(&mut app);
        let blocked = frame_text(&mut app);
        assert!(blocked.contains("Current selection"), "{blocked}");
        assert!(blocked.contains("The selection is empty."), "{blocked}");
        let disabled = *label_centers(&mut app, "Generate")
            .iter()
            .max_by(|left, right| left.y.total_cmp(&right.y))
            .expect("the Generate button is painted");
        click(&mut app, disabled, egui::Modifiers::NONE);
        assert_eq!(platform.generation_count(), 0);
        app.submit_generation();
        assert_eq!(platform.generation_count(), 0);
        assert_eq!(app.generate.note, "The selection is empty.");
        assert_eq!(app.status(), "The selection is empty.");
        assert_eq!(app.session().revision(), revision);
        assert_eq!(current(&app), pixels);

        app.deselect();
        assert!(!app.selection_blocks_generation());
        assert_eq!(app.generation_scope_label(), "Entire canvas");
        app.select_all();
        assert_eq!(app.generation_scope_label(), "Entire canvas");
        assert!(!app.selection_blocks_generation());
    }

    #[test]
    fn live_coverage_is_classified_once_per_mask_and_the_empty_warning_waits() {
        let (mut app, platform) = app();
        app.open_generate();
        app.execute(Command::SelectRectangle {
            x: 0,
            y: 0,
            width: 2,
            height: 4,
            mode: SelectionMode::Replace,
        });
        let (label, empty) = app.panel_scope();
        assert_eq!(label, "Current selection");
        assert!(!empty);
        let allocation = app.cached_live_allocation().expect("the mask is cached");
        assert_eq!(allocation, active_mask(&app).allocation());
        let (label, empty) = app.panel_scope();
        assert_eq!((label, empty), ("Current selection", false));
        assert_eq!(app.cached_live_allocation(), Some(allocation));

        let (_request, reply) = begin_generation(&mut app, &platform, "wing");
        app.execute(Command::SelectRectangle {
            x: 100,
            y: 100,
            width: 2,
            height: 2,
            mode: SelectionMode::Replace,
        });
        let (label, empty) = app.panel_scope();
        assert_eq!((label, empty), ("Current selection", false));
        let _ = frame_text(&mut app);
        let pending = frame_text(&mut app);
        assert!(pending.contains("Current selection"), "{pending}");
        assert!(!pending.contains("The selection is empty."), "{pending}");
        finish_generation(
            &mut app,
            reply,
            colored_png(
                1,
                1,
                Rgba {
                    r: 200,
                    g: 10,
                    b: 10,
                    a: 255,
                },
            ),
        );
        let _ = frame_text(&mut app);
        let preview = frame_text(&mut app);
        assert!(preview.contains("Current selection"), "{preview}");
        assert!(!preview.contains("The selection is empty."), "{preview}");
        assert!(preview.contains("Apply as Layer"), "{preview}");

        app.discard_preview();
        let (label, empty) = app.panel_scope();
        assert_eq!((label, empty), ("Current selection", true));
        assert_ne!(app.cached_live_allocation(), Some(allocation));
        assert_eq!(
            app.cached_live_allocation(),
            Some(active_mask(&app).allocation())
        );
        let _ = frame_text(&mut app);
        let idle = frame_text(&mut app);
        assert!(idle.contains("The selection is empty."), "{idle}");
    }

    #[test]
    fn the_panel_follows_the_scripted_provider_capabilities() {
        use std::sync::Arc;

        use lascaux_generate::{ImageProvider, ProviderRegistry, ScriptedProvider};

        let scripted = Arc::new(ScriptedProvider::contrasting(Ok(Vec::new())));
        let mut registry = ProviderRegistry::new();
        registry.register(Arc::clone(&scripted) as Arc<dyn ImageProvider>);
        let openai = ProviderRegistry::builtin().list().remove(0);
        let (mut app, platform) = app();
        *platform.providers.borrow_mut() = registry.list();
        let models = &platform.providers.borrow()[0].models;
        assert_ne!(
            models[0].capabilities, openai.models[0].capabilities,
            "the scripted models differ from OpenAI"
        );
        assert_ne!(models[1].capabilities, openai.models[0].capabilities);

        app.open_generate();
        app.generate.prompt = "default".to_string();
        app.submit_generation();
        assert_eq!(
            platform.generation_route(),
            ("scripted".to_string(), "scripted-prompt".to_string())
        );
        assert_eq!(
            (app.generate.provider.as_str(), app.generate.model.as_str()),
            ("scripted", "scripted-prompt")
        );
        let (_request, reply) = platform.take_generation();
        reply.fail("stop");
        app.receive_generation();

        app.generate.reference = true;
        app.generate.prompt = "a circle".to_string();
        app.submit_generation();
        assert!(app.generate.reference);
        let (request, reply) = platform.take_generation();
        assert!(request.reference_png.is_none());
        reply.fail("stop");
        app.receive_generation();
        assert_eq!(app.generate.provider, "scripted");

        app.generate.model = "scripted-edit".to_string();
        app.generate.reference = false;
        app.generate.prompt = "edit this".to_string();
        app.submit_generation();
        assert!(!app.generate.reference);
        let (request, reply) = platform.take_generation();
        assert!(request.reference_png.is_some());
        reply.fail("stop");
        app.receive_generation();

        app.generate.reference = true;
        app.submit_generation();
        assert_eq!(
            platform.generation_route(),
            ("scripted".to_string(), "scripted-edit".to_string())
        );
        let (request, reply) = platform.take_generation();
        assert!(request.reference_png.is_some());
        assert_eq!((request.width, request.height), canvas_size(&app));
        reply.fail("stop");
        app.receive_generation();
        assert_eq!(app.generate.model, "scripted-edit");
    }

    #[test]
    fn switching_models_keeps_the_canvas_preference() {
        use lascaux_generate::ProviderListing;

        let (mut app, platform) = app();
        *platform.providers.borrow_mut() = vec![ProviderListing {
            id: "studio".to_string(),
            name: "Studio".to_string(),
            unavailable: None,
            models: vec![
                model_choice("both", "Both", true, true),
                model_choice("prompt", "Prompt", true, false),
                model_choice("edit", "Edit", false, true),
            ],
        }];
        app.open_generate();
        frame_uploads(&mut app);
        app.generate.reference = false;
        app.generate.model = "edit".to_string();
        frame_uploads(&mut app);
        assert!(
            !app.generate.reference,
            "an edit-only model must not store canvas sharing as the preference"
        );
        app.generate.prompt = "edit this".to_string();
        app.submit_generation();
        let (request, reply) = platform.take_generation();
        assert!(request.reference_png.is_some());
        assert!(!app.generate.reference);
        reply.fail("stop");
        app.receive_generation();

        app.generate.model = "prompt".to_string();
        frame_uploads(&mut app);
        assert!(!app.generate.reference);
        app.generate.prompt = "from words".to_string();
        app.submit_generation();
        let (request, reply) = platform.take_generation();
        assert!(request.reference_png.is_none());
        reply.fail("stop");
        app.receive_generation();

        app.generate.reference = true;
        app.generate.model = "prompt".to_string();
        frame_uploads(&mut app);
        assert!(app.generate.reference);
        app.generate.prompt = "still words".to_string();
        app.submit_generation();
        let (request, reply) = platform.take_generation();
        assert!(
            request.reference_png.is_none(),
            "a text-only model does not send the canvas"
        );
        assert!(app.generate.reference);
        reply.fail("stop");
        app.receive_generation();

        app.generate.model = "both".to_string();
        frame_uploads(&mut app);
        assert!(
            app.generate.reference,
            "returning to a model that can do either restores the saved preference"
        );
        app.generate.prompt = "with the canvas".to_string();
        app.submit_generation();
        let (request, reply) = platform.take_generation();
        assert!(request.reference_png.is_some());
        reply.fail("stop");
        app.receive_generation();

        app.generate.reference = false;
        frame_uploads(&mut app);
        app.generate.model = "both".to_string();
        app.generate.prompt = "without the canvas".to_string();
        app.submit_generation();
        let (request, _) = platform.take_generation();
        assert!(request.reference_png.is_none());
    }

    fn model_choice(
        id: &str,
        name: &str,
        text_to_image: bool,
        image_to_image: bool,
    ) -> lascaux_generate::ModelDescriptor {
        use lascaux_generate::{ModelCapabilities, ModelDescriptor};

        ModelDescriptor {
            id: id.to_string(),
            name: name.to_string(),
            capabilities: ModelCapabilities {
                text_to_image,
                image_to_image,
                max_reference_images: u32::from(image_to_image),
            },
        }
    }

    #[test]
    fn cancel_stays_enabled_when_another_provider_cannot_run() {
        use lascaux_generate::ProviderListing;

        let (mut app, platform) = app();
        *platform.providers.borrow_mut() = vec![
            ProviderListing {
                id: "atlas".to_string(),
                name: "Atlas".to_string(),
                unavailable: None,
                models: vec![model_choice("atlas-both", "Atlas Both", true, true)],
            },
            ProviderListing {
                id: "gemini".to_string(),
                name: "Gemini".to_string(),
                unavailable: Some("GEMINI_API_KEY is not set".to_string()),
                models: vec![model_choice("gemini-image", "Gemini Image", true, true)],
            },
        ];
        app.open_generate();
        frame_uploads(&mut app);
        app.generate.prompt = "a circle".to_string();
        app.submit_generation();
        assert_eq!(platform.generation_count(), 1);
        assert_eq!(app.generate.note, "Generating…");
        assert_eq!(app.generate.provider, "atlas");

        frame_uploads(&mut app);
        let provider_label = label_center(&mut app, "Atlas");
        click(&mut app, provider_label, egui::Modifiers::NONE);
        let open_menu = frame_text(&mut app);
        assert!(
            !open_menu.contains("Gemini"),
            "provider selection stays closed during generation: {open_menu}"
        );
        let model_label = label_center(&mut app, "Atlas Both");
        click(&mut app, model_label, egui::Modifiers::NONE);
        let open_models = frame_text(&mut app);
        assert!(
            !open_models.contains("Gemini Image"),
            "model selection stays closed during generation: {open_models}"
        );
        assert_eq!(app.generate.provider, "atlas");

        app.generate.provider = "gemini".to_string();
        app.generate.model = "gemini-image".to_string();
        frame_uploads(&mut app);
        assert!(
            frame_text(&mut app).contains("GEMINI_API_KEY is not set"),
            "the unavailable provider is what the panel is showing"
        );
        let cancel_label = label_center(&mut app, "Cancel");
        click(&mut app, cancel_label, egui::Modifiers::NONE);
        assert_eq!(
            app.generate.note,
            "Generation cancelled. The image service may still finish this request and charge for it."
        );
        app.generate.prompt = "another".to_string();
        app.submit_generation();
        assert_eq!(platform.generation_count(), 1);
    }

    fn label_center(app: &mut LascauxApp, label: &str) -> egui::Pos2 {
        label_centers(app, label)
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("the Generate panel did not paint {label}"))
    }

    fn label_centers(app: &mut LascauxApp, label: &str) -> Vec<egui::Pos2> {
        let output = run_frame(app);
        let mut centers = Vec::new();
        for clipped in &output.shapes {
            collect_text_centers(&clipped.shape, label, &mut centers);
        }
        output.drop_without_applying_deltas();
        centers
    }

    fn frame_text(app: &mut LascauxApp) -> String {
        let output = run_frame(app);
        let text = painted_text(&output);
        output.drop_without_applying_deltas();
        text
    }

    fn run_frame(app: &mut LascauxApp) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(960.0, 640.0),
            )),
            ..Default::default()
        };
        let ctx = app.ctx.clone();
        ctx.run_ui(input, |ui| app.show(ui))
    }

    fn collect_text_centers(shape: &egui::Shape, label: &str, centers: &mut Vec<egui::Pos2>) {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                centers.push(text.visual_bounding_rect().center());
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_text_centers(shape, label, centers);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn an_unavailable_shell_and_an_empty_prompt_do_not_start() {
        let (mut app, platform) = app();
        platform.generation_blocked.set(true);
        app.open_generate();
        app.generate.prompt = "a circle".to_string();
        frame_uploads(&mut app);
        let generate = *label_centers(&mut app, "Generate")
            .iter()
            .max_by(|left, right| left.y.total_cmp(&right.y))
            .expect("the Generate button is painted");
        click(&mut app, generate, egui::Modifiers::NONE);
        assert_eq!(platform.generation_count(), 0);
        assert_eq!(
            app.generate.note, "",
            "Generate stays disabled while the provider cannot run"
        );
        app.submit_generation();
        assert_eq!(platform.generation_count(), 0);
        assert!(app.status().contains("not available"));

        platform.generation_blocked.set(false);
        app.generate.prompt.clear();
        app.submit_generation();
        assert_eq!(platform.generation_count(), 0);
        assert_eq!(app.status(), "Enter a prompt.");
    }

    #[test]
    fn closing_a_view_keeps_the_document_until_file_close() {
        let (mut app, _platform) = app();
        let id = app.document_id.unwrap();
        app.rotate();
        let edited = current(&app);
        let view = app.world.focused_view().unwrap();
        app.close_view(view);
        assert!(app.studio.is_open(id));
        assert!(app.document_id.is_none());
        assert_eq!(app.world.views_of(id).count(), 0);
        assert_eq!(snapshot(app.studio.session(id).unwrap().document()), edited);

        app.switch_to(id);
        assert_eq!(app.document_id, Some(id));
        assert_eq!(app.world.views_of(id).count(), 1);
        assert_eq!(current(&app), edited);

        app.close_document();
        app.confirm_discard();
        assert!(!app.studio.is_open(id));
    }

    #[test]
    fn a_hidden_view_releases_its_texture_until_it_is_shown() {
        let (mut app, _platform) = app();
        assert_eq!(frame_uploads(&mut app).len(), 1);
        assert_eq!(frame_uploads(&mut app), []);
        let view = app.world.focused_view().unwrap();
        let object = app.world.object_for_view(view).unwrap();
        app.world.set_visible(object, false).unwrap();
        assert_eq!(frame_uploads(&mut app), []);
        assert!(app.views.get(&view).unwrap().document_texture().is_none());

        let id = app.studio.documents().next().unwrap();
        app.switch_to(id);
        assert_eq!(frame_uploads(&mut app).len(), 1);
        assert_eq!(frame_uploads(&mut app), []);
    }

    #[test]
    fn the_window_move_resize_and_image_resize_stay_distinct() {
        let (mut app, _platform) = placed_app();
        let id = app.document_id.unwrap();
        let object = app.world.artwork_for(id).unwrap();
        let before = app.world.frame(object).unwrap();
        let size = canvas_size(&app);
        let origin = app.workspace_origin;
        let title = origin + egui::vec2(before.x + 30.0, before.y + 10.0);
        drag(&mut app, title, title + egui::vec2(36.0, 24.0), false);
        let moved = app.world.frame(object).unwrap();
        assert!(
            (moved.x - before.x).abs() > 8.0 || (moved.y - before.y).abs() > 8.0,
            "title drag should move the window: {before:?} -> {moved:?}"
        );
        assert_eq!(moved.width, before.width);
        assert_eq!(moved.height, before.height);
        assert_eq!(canvas_size(&app), size);

        app.select_tool(Tool::Hand);
        let view_before = placement(&app).0;
        let (_, screen) = placement(&app);
        let from = screen.rect.center();
        drag(&mut app, from, from + egui::vec2(40.0, -20.0), false);
        assert_eq!(app.world.frame(object).unwrap(), moved);
        assert_ne!(placement(&app).0, view_before);
        assert_eq!(canvas_size(&app), size);

        let edge = origin + egui::vec2(moved.right() - 2.0, moved.y + moved.height / 2.0);
        drag(&mut app, edge, edge + egui::vec2(48.0, 0.0), false);
        let resized = app.world.frame(object).unwrap();
        assert!(resized.width > moved.width);
        assert_eq!(canvas_size(&app), size);

        app.open_resize();
        set_resize_size(&mut app, "8", "5");
        app.confirm_resize();
        assert_eq!(app.world.frame(object).unwrap(), resized);
        assert_eq!(canvas_size(&app), (8, 5));
    }

    #[test]
    fn a_click_on_a_covered_window_raises_it_and_each_painting_has_one_view() {
        let (mut app, _platform) = app();
        let startup = app.document_id.unwrap();
        app.install(Document::new(3, 3).unwrap(), "other.png".to_string(), false);
        let other = app.document_id.unwrap();
        frame_uploads(&mut app);
        assert_eq!(app.world.views_of(startup).count(), 1);
        assert_eq!(app.world.views_of(other).count(), 1);
        assert_ne!(
            app.world.views_of(startup).next(),
            app.world.views_of(other).next()
        );

        let back = app.world.artwork_for(startup).unwrap();
        let front = app.world.artwork_for(other).unwrap();
        let back_frame = app.world.frame(back).unwrap();
        let title = app.workspace_origin + egui::vec2(back_frame.x + 8.0, back_frame.y + 10.0);
        click(&mut app, title, egui::Modifiers::NONE);
        assert_eq!(app.document_id, Some(startup));
        assert_eq!(app.file_name(), "untitled.png");
        let front_frame = app.world.frame(front).unwrap();
        let overlap = lascaux_studio::WorldPoint {
            x: front_frame.x + 40.0,
            y: front_frame.y + 40.0,
        };
        assert_eq!(app.world.hit(overlap), Some(back));
    }

    #[test]
    fn a_click_on_generate_does_not_focus_the_painting_underneath() {
        let (mut app, platform) = app();
        let first = app.document_id.unwrap();
        app.install(Document::new(4, 4).unwrap(), "other.png".to_string(), false);
        let second = app.document_id.unwrap();
        app.switch_to(first);
        app.open_generate();
        frame_uploads(&mut app);
        let underneath = app.world.artwork_for(second).unwrap();
        let frame = app.world.frame(underneath).unwrap();
        let target = app.workspace_origin
            + egui::vec2(frame.x + frame.width * 0.5, frame.y + frame.height * 0.5);
        place_generate_window(&app, target);
        frame_uploads(&mut app);
        click(&mut app, target, egui::Modifiers::NONE);
        assert_eq!(app.document_id, Some(first));
        assert_eq!(app.world.focused_document(), Some(first));
        assert_ne!(app.world.focused(), Some(underneath));
        app.generate.prompt = "a red square".to_string();
        app.submit_generation();
        let (_request, reply) = platform.take_generation();
        reply.succeed(colored_png(
            1,
            1,
            Rgba {
                r: 200,
                g: 0,
                b: 0,
                a: 255,
            },
        ));
        app.receive_generation();
        assert_eq!(
            app.studio
                .session(first)
                .unwrap()
                .document()
                .layer_ids()
                .count(),
            1
        );
        assert_eq!(app.generate.note, "Preview ready.");
        assert!(app.canvas_overlay(second).is_none());
        app.apply_preview();
        assert!(
            app.studio
                .session(first)
                .unwrap()
                .document()
                .layer_ids()
                .count()
                > 1
        );
        assert_eq!(
            app.studio
                .session(second)
                .unwrap()
                .document()
                .layer_ids()
                .count(),
            1
        );
        assert_eq!(app.document_id, Some(first));
    }

    #[test]
    fn sliding_an_artwork_off_the_workspace_does_not_reflow_its_view() {
        let (mut app, _platform) = app();
        frame_uploads(&mut app);
        let (before_view, before_screen) = placement(&app);
        let id = app.document_id.unwrap();
        let object = app.world.artwork_for(id).unwrap();
        let frame = app.world.frame(object).unwrap();
        let from = lascaux_studio::WorldPoint {
            x: frame.x + 16.0,
            y: frame.y + 8.0,
        };
        app.world
            .begin_gesture(object, lascaux_studio::GestureKind::Move, from)
            .unwrap();
        let shift = app.workspace_origin.y + frame.y + frame.height * 0.35;
        app.world
            .update_gesture(lascaux_studio::WorldPoint {
                x: from.x,
                y: from.y - shift,
            })
            .unwrap();
        app.world.end_gesture();
        let moved = app.world.frame(object).unwrap();
        assert!(
            moved.y < 0.0,
            "part of the window should leave the workspace"
        );
        assert!(
            moved.y + moved.height > 80.0,
            "part of the window should remain inside"
        );
        assert_eq!(moved.width, frame.width);
        assert_eq!(moved.height, frame.height);
        frame_uploads(&mut app);
        let (after_view, after_screen) = placement(&app);
        assert_eq!(after_view.zoom(), before_view.zoom());
        assert_eq!(after_screen.rect.size(), before_screen.rect.size());
        let origin = egui::Pos2::ZERO;
        let before_local = before_view
            .document_to_screen(before_screen)
            .mul_pos(origin)
            - before_screen.rect.min.to_vec2();
        let after_local = after_view.document_to_screen(after_screen).mul_pos(origin)
            - after_screen.rect.min.to_vec2();
        assert!(
            (before_local - after_local).length() < 0.5,
            "document origin moved inside the window: {before_local:?} -> {after_local:?}"
        );
        let window_delta = egui::vec2(moved.x - frame.x, moved.y - frame.y);
        let screen_delta = after_screen.rect.min - before_screen.rect.min;
        assert!(
            (screen_delta - window_delta).length() < 1.0,
            "canvas rect {screen_delta:?} did not follow the window {window_delta:?}"
        );
    }

    #[test]
    fn a_window_that_covers_the_menu_does_not_take_the_menu_click() {
        let (mut app, _platform) = app();
        let id = app.document_id.unwrap();
        frame_uploads(&mut app);
        let object = app.world.artwork_for(id).unwrap();
        let frame = app.world.frame(object).unwrap();
        let from = lascaux_studio::WorldPoint {
            x: frame.x + 16.0,
            y: frame.y + 8.0,
        };
        app.world
            .begin_gesture(object, lascaux_studio::GestureKind::Move, from)
            .unwrap();
        let shift = app.workspace_origin.y + frame.y + 8.0;
        app.world
            .update_gesture(lascaux_studio::WorldPoint {
                x: from.x,
                y: from.y - shift,
            })
            .unwrap();
        app.world.end_gesture();
        frame_uploads(&mut app);
        let moved = app.world.frame(object).unwrap();
        let click_at = egui::pos2(22.0, app.workspace_origin.y * 0.5);
        let screen_top = app.workspace_origin.y + moved.y;
        assert!(
            screen_top < click_at.y,
            "the window should cover the menu click, top {screen_top} click {click_at}"
        );
        click(&mut app, click_at, egui::Modifiers::NONE);
        assert!(app.ctx.any_popup_open(), "the File menu should open");
        assert_eq!(app.document_id, Some(id));
        assert!(!app.painting.is_drawing());
    }

    #[test]
    fn an_oversized_view_does_not_cancel_another_documents_stroke() {
        let (mut app, _platform) = app();
        let small = app.document_id.unwrap();
        app.install(
            Document::new(4096, 4).unwrap(),
            "big.png".to_string(),
            false,
        );
        app.switch_to(small);
        app.select_tool(Tool::Brush);
        frame_uploads(&mut app);
        let from = placement(&app).1.rect.center();
        send(&mut app, vec![egui::Event::PointerMoved(from)]);
        send(&mut app, vec![button(from, true)]);
        send(
            &mut app,
            vec![egui::Event::PointerMoved(from + egui::vec2(6.0, 4.0))],
        );
        assert!(app.painting.is_drawing());
        send(
            &mut app,
            vec![egui::Event::PointerMoved(from + egui::vec2(10.0, 6.0))],
        );
        assert!(
            app.painting.is_drawing(),
            "drawing the other document cancelled this stroke"
        );
        assert_eq!(app.document_id, Some(small));
    }

    /// The center of one tool icon in the tools window, counted from the top.
    fn tool_icon(app: &LascauxApp, row: usize) -> egui::Pos2 {
        let toolbar = app
            .world
            .chrome(lascaux_studio::ObjectRole::Toolbar)
            .expect("the tools window is open");
        let frame = app
            .world
            .frame(toolbar)
            .expect("the tools window has a frame");
        let button = super::toolbar::BUTTON;
        let pitch = button + app.ctx.global_style().spacing.item_spacing.y;
        app.workspace_origin
            + egui::vec2(
                frame.x + 4.0 + button / 2.0,
                frame.y + lascaux_studio::TITLE_BAR + row as f32 * pitch + button / 2.0,
            )
    }

    /// A tool icon takes the press and the release in one click, even when the
    /// click is what raises the tools window. Raising draws it later in the
    /// frame, and a widget id that moved would drop the press.
    #[test]
    fn one_click_on_a_tool_icon_picks_the_tool() {
        let icons = [
            (0usize, Tool::Brush),
            (1, Tool::Eraser),
            (2, Tool::Marquee),
            (3, Tool::Lasso),
            (4, Tool::Hand),
            (5, Tool::Zoom),
        ];
        for (row, tool) in icons {
            let (mut app, _platform) = app();
            app.install(
                Document::new(300, 200).unwrap(),
                "wide.png".to_string(),
                false,
            );
            // The artwork is in front, so the click raises the tools window.
            app.select_tool(match tool {
                Tool::Brush => Tool::Zoom,
                _ => Tool::Brush,
            });
            frame_uploads(&mut app);

            let icon = tool_icon(&app, row);
            click(&mut app, icon, egui::Modifiers::NONE);

            let toolbar = app.world.chrome(lascaux_studio::ObjectRole::Toolbar);
            assert_eq!(app.tool(), tool, "icon {row} did not pick {tool:?}");
            assert_eq!(
                app.world.focused(),
                toolbar,
                "icon {row} lost the tools window"
            );
        }
    }

    /// The same click that raises the artwork window also starts the stroke.
    #[test]
    fn one_stroke_paints_an_artwork_that_starts_behind() {
        let (mut app, _platform) = placed_app();
        press(&mut app, egui::Key::B, egui::Modifiers::NONE);
        let layers = app
            .world
            .chrome(lascaux_studio::ObjectRole::Layers)
            .expect("the layers window is open");
        app.focus_object(layers);
        frame_uploads(&mut app);

        let (_, screen) = placement(&app);
        let from = screen.rect.center();
        let before = current(&app);

        drag(&mut app, from, from + egui::vec2(48.0, -12.0), false);

        assert_ne!(current(&app), before, "the first stroke was lost");
    }

    #[test]
    fn the_default_layout_can_change_the_brush() {
        let (mut app, _platform) = app();
        app.select_tool(Tool::Brush);
        frame_uploads(&mut app);
        let options = app
            .world
            .chrome(lascaux_studio::ObjectRole::ToolOptions)
            .unwrap();
        let frame = app.world.frame(options).unwrap();
        let content = frame.height - lascaux_studio::TITLE_BAR - 4.0;
        assert!(content >= 32.0, "tool options content is {content} points");
        let y = app.workspace_origin.y + frame.y + lascaux_studio::TITLE_BAR + content * 0.5;
        let body_left = app.workspace_origin.x + frame.x + 8.0;
        let before = app.brush.size;
        let mut changed = false;
        let mut x = body_left;
        while x < body_left + 420.0 {
            let from = egui::pos2(x, y);
            drag(&mut app, from, from + egui::vec2(36.0, 0.0), false);
            if (app.brush.size - before).abs() > 0.5 {
                changed = true;
                break;
            }
            x += 28.0;
        }
        assert!(changed, "brush size stayed {before}");
        assert_eq!(app.tool(), Tool::Brush);
    }

    #[test]
    fn a_modal_keeps_its_document_when_the_workspace_is_asked_to_move() {
        let (mut app, _platform) = app();
        let first = app.document_id.unwrap();
        app.install(Document::new(6, 6).unwrap(), "other.png".to_string(), false);
        let second = app.document_id.unwrap();
        app.switch_to(first);
        frame_uploads(&mut app);
        app.open_resize();
        let object = app.world.artwork_for(first).unwrap();
        let frame = app.world.frame(object).unwrap();
        app.maximize_artwork();
        app.focus_artwork();
        app.reset_layout();
        app.restore_tools();
        app.switch_to(second);
        assert_eq!(app.document_id, Some(first));
        assert_eq!(app.world.frame(object).unwrap(), frame);
        assert!(matches!(
            app.modal,
            Modal::Resize { document, .. } if document == first
        ));

        app.modal = Modal::Resize {
            document: first,
            width_text: "7".to_string(),
            height_text: "3".to_string(),
        };
        app.document_id = Some(second);
        app.studio.switch(second).unwrap();
        app.confirm_resize();
        assert_eq!(app.studio.session(first).unwrap().document().width(), 7);
        assert_eq!(app.studio.session(second).unwrap().document().width(), 6);
        assert!(matches!(app.modal, Modal::None));

        app.switch_to(second);
        app.rotate();
        app.close_document();
        assert!(matches!(
            app.modal,
            Modal::ConfirmDiscard(Discard::CloseDocument(id)) if id == second
        ));
        app.document_id = Some(first);
        app.confirm_discard();
        assert!(!app.studio.is_open(second));
        assert!(app.studio.is_open(first));
    }

    #[test]
    fn painting_two_documents_keeps_the_brush_and_each_history() {
        let (mut app, _platform) = app();
        let first = app.document_id.unwrap();
        app.select_tool(Tool::Brush);
        app.install(Document::new(8, 8).unwrap(), "b.png".to_string(), false);
        let second = app.document_id.unwrap();
        frame_uploads(&mut app);
        let before_second = app.studio.session(second).unwrap().revision();
        let from = placement(&app).1.rect.center();
        drag(&mut app, from, from + egui::vec2(12.0, 8.0), false);
        let second_revision = app.studio.session(second).unwrap().revision();
        assert_ne!(second_revision, before_second);
        app.switch_to(first);
        frame_uploads(&mut app);
        let from = placement(&app).1.rect.center();
        let before = app.studio.session(first).unwrap().revision();
        drag(&mut app, from, from + egui::vec2(8.0, 6.0), false);
        let painted = app.studio.session(first).unwrap().revision();
        assert_ne!(painted, before);
        assert_eq!(app.tool(), Tool::Brush);
        assert_eq!(
            app.studio.session(second).unwrap().revision(),
            second_revision
        );
        let view = app.world.focused_view().unwrap();
        app.close_view(view);
        app.switch_to(first);
        app.undo();
        assert_eq!(app.studio.session(first).unwrap().revision(), before);
        assert_eq!(
            app.studio.session(second).unwrap().revision(),
            second_revision
        );
    }

    fn place_generate_window(app: &LascauxApp, center: egui::Pos2) {
        let id = egui::Id::unique("lascaux-generate");
        let Some(mut state) = egui::AreaState::load(&app.ctx, id) else {
            panic!("the Generate window has no area yet");
        };
        let size = state.size.unwrap_or(egui::vec2(280.0, 180.0));
        state.set_left_top_pos(center - size * 0.5);
        let layer = egui::LayerId::new(egui::Order::Middle, id);
        app.ctx
            .memory_mut(|memory| memory.areas_mut().set_state(layer, state));
    }

    use lascaux_studio::{EncodedStudio, FileAssociation, StudioImage};

    use super::{LoadedStudio, StudioStored};

    use super::PersistReply;

    #[derive(Clone)]
    struct MemoryStudio {
        boot: Rc<RefCell<Result<Option<StudioImage>, String>>>,
        stored: Rc<RefCell<Option<StudioImage>>>,
        writes: Rc<Cell<u32>>,
        fail_now: Rc<Cell<bool>>,
        unsaved: Rc<Cell<bool>>,
        missing_paths: Rc<Cell<bool>>,
        backup_bytes: Rc<RefCell<Option<Vec<u8>>>>,
        committed: Rc<Cell<u64>>,
        authorize_paths: Rc<Cell<bool>>,
        restores: Rc<Cell<u32>>,
        writer: Rc<Cell<bool>>,
    }

    impl Default for MemoryStudio {
        fn default() -> Self {
            Self {
                boot: Rc::new(RefCell::new(Ok(None))),
                stored: Rc::new(RefCell::new(None)),
                writes: Rc::new(Cell::new(0)),
                fail_now: Rc::new(Cell::new(false)),
                unsaved: Rc::new(Cell::new(false)),
                missing_paths: Rc::new(Cell::new(false)),
                backup_bytes: Rc::new(RefCell::new(None)),
                committed: Rc::new(Cell::new(0)),
                authorize_paths: Rc::new(Cell::new(true)),
                restores: Rc::new(Cell::new(0)),
                writer: Rc::new(Cell::new(true)),
            }
        }
    }

    impl MemoryStudio {
        fn open(self) -> LascauxApp {
            LascauxApp::new(Box::new(self), egui::Context::default())
        }

        fn store_encoded(&self, generation: u64, encoded: EncodedStudio) -> StudioStored {
            if generation < self.committed.get() {
                return StudioStored::Stale {
                    committed: self.committed.get(),
                };
            }
            self.committed.set(generation);
            let mut image = self.stored.borrow().clone().unwrap_or(StudioImage {
                manifest: Vec::new(),
                blobs: Vec::new(),
            });
            for (hash, bytes) in encoded.blobs {
                if let Some(existing) = image.blobs.iter_mut().find(|(stored, _)| stored == &hash) {
                    existing.1 = bytes;
                } else {
                    image.blobs.push((hash, bytes));
                }
            }
            image.manifest = encoded.manifest;
            *self.stored.borrow_mut() = Some(image);
            self.writes.set(self.writes.get() + 1);
            StudioStored::Stored
        }

        fn relaunch(&self) -> LascauxApp {
            let next = self.clone();
            *next.boot.borrow_mut() = Ok(next.stored.borrow().clone());
            next.open()
        }
    }

    impl Platform for MemoryStudio {
        fn open_file(&self, reply: Reply) {
            reply.send(FileEvent::Cancelled);
        }

        fn import_png(&self, reply: Reply) {
            reply.send(FileEvent::Cancelled);
        }

        fn export_png(&self, _file_name: String, _bytes: Vec<u8>, reply: Reply) {
            reply.send(FileEvent::Cancelled);
        }

        fn save_project(&self, _save: ProjectSave, _bytes: Vec<u8>, reply: Reply) {
            reply.send(FileEvent::Cancelled);
        }

        fn bind_opened_project(&self, _document: super::DocumentId, _bound: bool) {}

        fn stores_studio(&self) -> bool {
            true
        }

        fn load_studio(&self) -> Result<Option<LoadedStudio>, String> {
            match self.boot.borrow().clone() {
                Ok(Some(image)) => {
                    let stored =
                        lascaux_studio::checkpoint_generation(&image.manifest).unwrap_or(0);
                    Ok(Some(LoadedStudio {
                        generation: self.committed.get().max(stored),
                        image,
                    }))
                }
                Ok(None) => Ok(None),
                Err(error) => Err(error),
            }
        }

        fn studio_is_writer(&self) -> bool {
            self.writer.get()
        }

        fn save_studio(&self, generation: u64, encoded: EncodedStudio, reply: PersistReply) {
            if !self.writer.get() {
                reply.fail(super::OTHER_WINDOW.to_string());
                return;
            }
            if self.fail_now.get() {
                reply.fail("disk full");
                return;
            }
            match self.store_encoded(generation, encoded) {
                StudioStored::Stored => reply.succeed(),
                StudioStored::Stale { committed } => reply.stale(committed),
            }
        }

        fn save_studio_now(
            &self,
            generation: u64,
            encoded: EncodedStudio,
        ) -> Result<StudioStored, String> {
            if !self.writer.get() {
                return Err(super::OTHER_WINDOW.to_string());
            }
            if self.fail_now.get() {
                return Err("disk full".to_string());
            }
            Ok(self.store_encoded(generation, encoded))
        }

        fn file_association(&self, document: super::DocumentId) -> FileAssociation {
            if self.authorize_paths.get() {
                FileAssociation::Path(format!("paint-{}.lascaux", document.raw()))
            } else {
                FileAssociation::None
            }
        }

        fn retire_studio(&self) {
            self.authorize_paths.set(false);
        }

        fn restore_file(
            &self,
            _document: super::DocumentId,
            association: &FileAssociation,
        ) -> bool {
            self.restores.set(self.restores.get() + 1);
            match association {
                FileAssociation::Path(_) => !self.missing_paths.get(),
                FileAssociation::None | FileAssociation::Browser => true,
            }
        }

        fn set_unsaved(&self, unsaved: bool) {
            self.unsaved.set(unsaved);
        }

        fn save_backup(&self, _file_name: String, bytes: Vec<u8>, reply: Reply) {
            *self.backup_bytes.borrow_mut() = Some(bytes);
            reply.send(FileEvent::Exported {
                file_name: "studio.lascaux-studio".to_string(),
            });
        }
    }

    #[test]
    fn a_stored_studio_starts_empty_until_the_user_opens_something() {
        let store = MemoryStudio::default();
        let mut app = store.clone().open();
        assert!(app.document_id.is_none());
        assert_eq!(app.studio.documents().count(), 0);
        frame_uploads(&mut app);
        assert!(app.document_id.is_none());
        assert_eq!(store.writes.get(), 0);
        let closed = close_requested_frame(&mut app);
        assert!(
            !closed
                .commands
                .contains(&egui::ViewportCommand::CancelClose)
        );
        assert_eq!(store.writes.get(), 0);
    }

    #[test]
    fn quitting_stores_the_studio_and_keeps_each_history() {
        let store = MemoryStudio::default();
        let mut app = store.clone().open();
        app.install(Document::new(4, 4).unwrap(), "one.png".to_string(), false);
        let first = app.document_id.unwrap();
        app.rotate();
        let first_revision = app.studio.session(first).unwrap().revision();
        app.install(Document::new(5, 3).unwrap(), "two.png".to_string(), false);
        let second = app.document_id.unwrap();
        app.rotate();
        app.rotate();
        let second_revision = app.studio.session(second).unwrap().revision();
        app.select_tool(Tool::Eraser);
        app.brush.size = 12.0;
        app.selection_mode = SelectionMode::Subtract;
        assert!(app.unsaved());
        let closed = close_requested_frame(&mut app);
        assert!(
            !closed
                .commands
                .contains(&egui::ViewportCommand::CancelClose)
        );
        assert!(matches!(app.modal, Modal::None));
        assert!(app.unsaved());
        assert!(!store.unsaved.get());
        assert_eq!(store.writes.get(), 1);

        let mut again = store.relaunch();
        assert_eq!(again.studio.documents().count(), 2);
        assert_eq!(
            again.studio.session(first).unwrap().revision(),
            first_revision
        );
        assert_eq!(
            again.studio.session(second).unwrap().revision(),
            second_revision
        );
        again.undo();
        assert_ne!(
            again.studio.session(second).unwrap().revision(),
            second_revision
        );
        assert_eq!(
            again.studio.session(first).unwrap().revision(),
            first_revision
        );
        again.switch_to(first);
        again.undo();
        assert_ne!(
            again.studio.session(first).unwrap().revision(),
            first_revision
        );
        assert_eq!(again.tool, Tool::Eraser);
        assert_eq!(again.brush.size, 12.0);
        assert_eq!(again.selection_mode, SelectionMode::Subtract);
        assert_eq!(again.contexts.get(&first).unwrap().file_name, "one.png");
        let view = again.world.focused_view().unwrap();
        assert!(again.views.get(&view).unwrap().export_camera().0);
    }

    #[test]
    fn a_failed_store_asks_before_quit_and_does_not_replace_the_studio() {
        let store = MemoryStudio::default();
        let mut app = store.clone().open();
        app.install(
            Document::new(4, 4).unwrap(),
            "sketch.png".to_string(),
            false,
        );
        app.rotate();
        store.fail_now.set(true);
        let closed = close_requested_frame(&mut app);
        assert!(
            closed
                .commands
                .contains(&egui::ViewportCommand::CancelClose)
        );
        assert!(matches!(app.modal, Modal::ConfirmDiscard(Discard::Close)));
        let prompt = app.discard_prompt();
        assert!(prompt.contains("could not be stored"));
        assert!(prompt.contains("sketch.png"));
        assert_eq!(store.writes.get(), 0);
        assert!(store.unsaved.get());
    }

    #[test]
    fn a_damaged_studio_is_not_overwritten() {
        let store = MemoryStudio::default();
        *store.boot.borrow_mut() = Err("the studio file is damaged".to_string());
        let mut app = store.clone().open();
        assert!(app.persist_hold);
        assert!(app.flush_studio().is_err());
        app.install(Document::new(4, 4).unwrap(), "one.png".to_string(), false);
        app.rotate();
        assert!(app.flush_studio().is_err());
        assert_eq!(store.writes.get(), 0);

        let mismatched = MemoryStudio::default();
        *mismatched.boot.borrow_mut() = Ok(Some(StudioImage {
            manifest: br#"{"format_version":99}"#.to_vec(),
            blobs: Vec::new(),
        }));
        let mut mismatched_app = mismatched.clone().open();
        assert!(mismatched_app.persist_hold);
        mismatched_app.install(Document::new(4, 4).unwrap(), "one.png".to_string(), false);
        assert!(mismatched_app.flush_studio().is_err());
        assert_eq!(mismatched.writes.get(), 0);
    }

    #[test]
    fn a_missing_project_path_stays_with_the_painting() {
        let store = MemoryStudio::default();
        let mut app = store.clone().open();
        app.install(Document::new(4, 4).unwrap(), "one.png".to_string(), true);
        app.rotate();
        app.flush_studio().unwrap();
        store.missing_paths.set(true);
        let again = store.relaunch();
        let id = again.document_id.unwrap();
        assert!(again.studio.is_open(id));
        assert!(
            again
                .contexts
                .get(&id)
                .unwrap()
                .status
                .contains("is missing")
        );
        assert!(again.contexts.get(&id).unwrap().status.contains(".lascaux"));
    }

    #[test]
    fn a_bad_backup_leaves_the_open_studio_in_place() {
        let store = MemoryStudio::default();
        let mut app = store.clone().open();
        app.install(Document::new(4, 4).unwrap(), "one.png".to_string(), false);
        let id = app.document_id.unwrap();
        app.rotate();
        let painted = app.studio.session(id).unwrap().revision();
        app.flush_studio().unwrap();
        app.backup_studio();
        app.receive_file_events();
        let backup = store.backup_bytes.borrow().clone().unwrap();
        app.restore_backup(b"this is not a studio");
        assert!(app.status().contains("could not restore"));
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.studio.session(id).unwrap().revision(), painted);
        assert_eq!(store.writes.get(), 1);

        app.rotate();
        let later = app.studio.session(id).unwrap().revision();
        assert_ne!(later, painted);
        app.restore_backup(&backup);
        assert!(matches!(app.modal, Modal::ConfirmRestore));
        assert_eq!(app.studio.session(id).unwrap().revision(), later);
        app.confirm_restore();
        assert_eq!(app.studio.session(id).unwrap().revision(), painted);
        assert!(app.status().contains("Restored the studio backup"));
        assert_eq!(store.restores.get(), 0);
        assert!(store.committed.get() > 1);
        let again = store.relaunch();
        assert_eq!(again.studio.session(id).unwrap().revision(), painted);
        assert_eq!(store.restores.get(), 1);
    }

    #[test]
    fn a_reader_does_not_become_the_writer_by_restoring_a_backup() {
        let store = MemoryStudio::default();
        let mut app = store.clone().open();
        app.install(Document::new(4, 4).unwrap(), "one.png".to_string(), false);
        let id = app.document_id.unwrap();
        app.rotate();
        let painted = app.studio.session(id).unwrap().revision();
        app.flush_studio().unwrap();
        app.backup_studio();
        app.receive_file_events();
        let backup = store.backup_bytes.borrow().clone().unwrap();
        let writes = store.writes.get();
        let committed = store.committed.get();
        store.writer.set(false);
        app.restore_backup(&backup);
        app.confirm_restore();
        assert!(app.persist_hold);
        assert_eq!(app.studio.session(id).unwrap().revision(), painted);
        assert_eq!(store.writes.get(), writes);
        assert_eq!(store.committed.get(), committed);
        app.rotate();
        assert!(app.flush_studio().is_err());
        assert_eq!(store.writes.get(), writes);
        assert_eq!(store.committed.get(), committed);
    }

    #[test]
    fn save_as_and_the_active_layer_are_stored_without_another_pixel_edit() {
        let store = MemoryStudio::default();
        let mut app = store.clone().open();
        app.install(
            Document::new(4, 4).unwrap(),
            "untitled.png".to_string(),
            false,
        );
        let id = app.document_id.unwrap();
        app.rotate();
        app.execute(Command::AddLayer);
        app.flush_studio().unwrap();
        let revision = app.studio.session(id).unwrap().revision();
        let top = app.session().document().layer_ids().last().unwrap();
        app.note_save(id, revision, "Landscape.lascaux".to_string());
        app.select_layer(top);
        app.flush_studio().unwrap();
        let again = store.relaunch();
        let context = again.contexts.get(&id).unwrap();
        assert_eq!(context.file_name, "Landscape.lascaux");
        assert_eq!(context.project_name.as_deref(), Some("Landscape.lascaux"));
        assert_eq!(context.saved, revision);
        assert!(!again.document_is_unsaved(id));
        assert_eq!(context.active, top);
    }

    #[test]
    fn an_edit_after_relaunch_is_stored_for_the_next_launch() {
        let store = MemoryStudio::default();
        let mut app = store.clone().open();
        app.install(Document::new(4, 4).unwrap(), "one.png".to_string(), false);
        let id = app.document_id.unwrap();
        app.rotate();
        app.flush_studio().unwrap();
        let mut again = store.relaunch();
        again.rotate();
        let revision = again.studio.session(id).unwrap().revision();
        again.flush_studio().unwrap();
        let third = store.relaunch();
        assert_eq!(third.studio.session(id).unwrap().revision(), revision);
        assert!(store.committed.get() > 1);
    }

    #[test]
    fn restoring_a_studio_drops_a_generation_aimed_at_the_previous_one() {
        let (mut app, platform) = app();
        let before = app.session().document().layer_ids().count();
        let (_request, reply) = begin_generation(&mut app, &platform, "red circle");
        let encoded = app.encode_studio().unwrap();
        let bytes = lascaux_studio::to_portable(&StudioImage {
            manifest: encoded.manifest,
            blobs: encoded.blobs,
        })
        .unwrap();
        app.restore_backup(&bytes);
        app.confirm_restore();
        finish_generation(
            &mut app,
            reply,
            colored_png(
                1,
                1,
                Rgba {
                    r: 1,
                    g: 2,
                    b: 3,
                    a: 255,
                },
            ),
        );
        assert_eq!(app.session().document().layer_ids().count(), before);
    }
}
