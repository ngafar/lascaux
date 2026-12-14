//! Generate panel. The network call belongs to the shell. This module captures
//! the document and inserts one layer when the image comes back.

use std::mem::replace;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use lascaux_engine::{Command, LayerId, png_bytes};
use lascaux_generate::{
    GenerationRequest, PlanError, SkipReason, layer_name_from_prompt, output_size, plan_raster,
};
use lascaux_studio::DocumentId;

use super::LascauxApp;
use super::dialogs::Modal;
use super::platform::{GenerationAvailability, GenerationDone, GenerationReply};

pub(crate) struct GenerateUi {
    open: bool,
    pub(crate) prompt: String,
    pub(crate) reference: bool,
    pub(crate) note: String,
    activity: Activity,
}

enum Activity {
    Idle,
    /// One request is in flight. A second submit is ignored until it finishes.
    Pending(Pending),
    /// Cancel was requested. The worker has not returned, so another submit waits.
    Cancelling {
        id: u64,
    },
    /// The image is back. Insertion waits until the active gesture or dialog ends.
    Held(Held),
}

const CANCELLED_IN_FLIGHT: &str =
    "Generation cancelled. The image service may still finish this request and charge for it.";
const CANCELLED_HELD: &str = "Generation cancelled. The image will not be inserted.";

struct Pending {
    id: u64,
    document: DocumentId,
    above: LayerId,
    prompt: String,
    cancel: Arc<AtomicBool>,
    epoch: u64,
}

struct Held {
    document: DocumentId,
    above: LayerId,
    prompt: String,
    png: Vec<u8>,
    epoch: u64,
}

impl GenerateUi {
    pub(crate) fn new() -> Self {
        Self {
            open: false,
            prompt: String::new(),
            reference: false,
            note: String::new(),
            activity: Activity::Idle,
        }
    }

    fn is_busy(&self) -> bool {
        !matches!(self.activity, Activity::Idle)
    }

    fn is_pending(&self) -> bool {
        matches!(self.activity, Activity::Pending(_))
    }
}

impl LascauxApp {
    pub(crate) fn open_generate(&mut self) {
        if self.document_id.is_none() {
            return;
        }
        self.generate.open = true;
    }

    pub(crate) fn submit_generation(&mut self) {
        // One generation at a time, including an image waiting out a gesture.
        if self.generate.is_busy() {
            return;
        }
        let Some(document) = self.document_id else {
            return;
        };
        if let GenerationAvailability::Unavailable(message) =
            self.platform.generation_availability()
        {
            self.reject_generation(message);
            return;
        }
        let prompt = self.generate.prompt.clone();
        if layer_name_from_prompt(&prompt).is_err() {
            self.reject_generation("Enter a prompt.");
            return;
        }
        let reference_png = if self.generate.reference {
            match png_bytes(self.session().document()) {
                Ok(bytes) => Some(bytes),
                Err(error) => {
                    self.reject_generation(&error.to_string());
                    return;
                }
            }
        } else {
            None
        };
        let (width, height) = output_size(
            self.session().document().width(),
            self.session().document().height(),
        );
        let id = self.next_generation;
        self.next_generation += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        self.generate.activity = Activity::Pending(Pending {
            id,
            document,
            above: self.active(),
            prompt: prompt.clone(),
            cancel: Arc::clone(&cancel),
            epoch: self.studio_epoch,
        });
        self.generate.note = "Generating…".to_string();
        self.platform.start_generation(
            GenerationRequest {
                prompt,
                reference_png,
                width,
                height,
            },
            cancel,
            GenerationReply::new(id, self.gen_sender.clone(), self.ctx.clone()),
        );
    }

    pub(crate) fn cancel_generation(&mut self) {
        match replace(&mut self.generate.activity, Activity::Idle) {
            Activity::Pending(pending) => {
                pending.cancel.store(true, Ordering::Relaxed);
                // The worker is still running. Stay busy until its reply arrives
                // so a new request cannot start. The socket is not aborted.
                self.generate.activity = Activity::Cancelling { id: pending.id };
                self.generate.note = CANCELLED_IN_FLIGHT.to_string();
            }
            Activity::Held(_) => {
                self.generate.note = CANCELLED_HELD.to_string();
            }
            other => self.generate.activity = other,
        }
    }

    pub(crate) fn receive_generation(&mut self) {
        while let Ok(done) = self.gen_events.try_recv() {
            self.complete_generation(done);
        }
    }

    fn reject_generation(&mut self, message: &str) {
        self.generate.note = message.to_string();
        if let Some(id) = self.document_id {
            self.set_context_status(id, message.to_string());
        } else {
            self.window_status = message.to_string();
        }
    }

    fn complete_generation(&mut self, done: GenerationDone) {
        if let Activity::Cancelling { id } = self.generate.activity
            && id == done.id
        {
            self.generate.activity = Activity::Idle;
            return;
        }
        let Activity::Pending(current) = &self.generate.activity else {
            return;
        };
        if current.id != done.id {
            return;
        }
        let Activity::Pending(pending) = replace(&mut self.generate.activity, Activity::Idle)
        else {
            return;
        };
        if pending.cancel.load(Ordering::Relaxed) || pending.epoch != self.studio_epoch {
            self.generate.note = if pending.epoch != self.studio_epoch {
                "The generation was discarded because the studio was replaced.".to_string()
            } else {
                CANCELLED_IN_FLIGHT.to_string()
            };
            return;
        }
        let png = match done.result {
            Ok(png) => png,
            Err(message) => {
                self.reject_generation(&message);
                return;
            }
        };
        self.hold_or_insert(Held {
            document: pending.document,
            above: pending.above,
            prompt: pending.prompt,
            png,
            epoch: pending.epoch,
        });
    }

    pub(crate) fn commit_held_generation(&mut self) {
        if self.edit_in_progress() {
            return;
        }
        let Activity::Held(_) = &self.generate.activity else {
            return;
        };
        let Activity::Held(held) = replace(&mut self.generate.activity, Activity::Idle) else {
            return;
        };
        self.insert_held(held);
    }

    fn hold_or_insert(&mut self, held: Held) {
        if self.edit_in_progress() {
            self.generate.activity = Activity::Held(held);
            self.generate.note =
                "The image will be inserted when the current edit finishes.".to_string();
            return;
        }
        self.insert_held(held);
    }

    fn edit_in_progress(&self) -> bool {
        self.painting.is_drawing()
            || self.selecting.is_gesturing()
            || !matches!(self.modal, Modal::None)
    }

    fn insert_held(&mut self, held: Held) {
        if held.epoch != self.studio_epoch {
            self.generate.note =
                "The generation was discarded because the studio was replaced.".to_string();
            return;
        }
        if !self.studio.is_open(held.document) {
            self.reject_generation(skip_message(SkipReason::StaleDocument));
            return;
        }
        let (width, height, before, revision) = {
            let session = self
                .studio
                .session(held.document)
                .expect("the targeted document is open");
            let document = session.document();
            (
                document.width(),
                document.height(),
                document.layer_ids().collect::<Vec<_>>(),
                session.revision(),
            )
        };
        if !before.contains(&held.above) {
            self.reject_generation(skip_message(SkipReason::MissingLayer));
            return;
        }
        let planned = match plan_raster(&held.prompt, &held.png, width, height) {
            Ok(planned) => planned,
            Err(error) => {
                self.reject_generation(plan_message(error));
                return;
            }
        };
        let visible = self.document_id == Some(held.document);
        if visible {
            self.clear_drafts();
        }
        if let Err(error) = self.studio.execute(
            held.document,
            Command::InsertRasterLayer {
                above: held.above,
                x: planned.x,
                y: planned.y,
                width: planned.width,
                height: planned.height,
                pixels: planned.pixels,
                name: planned.name,
            },
        ) {
            let message = error.to_string();
            self.set_context_status(held.document, message.clone());
            self.generate.note = message;
            return;
        }
        let session = self
            .studio
            .session(held.document)
            .expect("the targeted document is open");
        if session.revision() == revision {
            if visible {
                self.generate.note = self.status().to_string();
            }
            return;
        }
        let added = session
            .document()
            .layer_ids()
            .find(|id| !before.contains(id));
        if let Some(added) = added
            && let Some(context) = self.contexts.get_mut(&held.document)
        {
            context.active = added;
            context.status.clear();
        }
        self.generate.note = "Inserted a layer.".to_string();
    }
}

fn skip_message(reason: SkipReason) -> &'static str {
    match reason {
        SkipReason::Cancelled => "Generation cancelled.",
        SkipReason::StaleDocument => {
            "The generation was discarded because that document is no longer open."
        }
        SkipReason::MissingLayer => {
            "The generation was discarded because its target layer is gone."
        }
    }
}

fn plan_message(error: PlanError) -> &'static str {
    match error {
        PlanError::EmptyPrompt => "Enter a prompt.",
        PlanError::MalformedImage => {
            "The image service returned a file that is not a usable image."
        }
    }
}

pub(crate) fn show(app: &mut LascauxApp, ctx: &egui::Context) {
    if !app.generate.open {
        return;
    }
    let mut open = app.generate.open;
    let mut prompt = app.generate.prompt.clone();
    let mut reference = app.generate.reference;
    let pending = app.generate.is_busy();
    let waiting = app.generate.is_pending();
    let note = app.generate.note.clone();
    let availability = app.platform.generation_availability();
    let mut submit = false;
    let mut cancel = false;
    egui::Window::new("Generate")
        .id(egui::Id::unique("lascaux-generate"))
        .collapsible(false)
        .resizable(true)
        .default_width(280.0)
        .open(&mut open)
        .show(ctx, |ui| {
            if let GenerationAvailability::Unavailable(message) = availability {
                ui.label(message);
            }
            ui.label("Prompt");
            ui.add_enabled_ui(
                matches!(availability, GenerationAvailability::Available),
                |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut prompt)
                            .desired_rows(3)
                            .hint_text("Describe the image"),
                    );
                    ui.checkbox(&mut reference, "Use current canvas as reference");
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!pending, egui::Button::new("Generate"))
                            .clicked()
                        {
                            submit = true;
                        }
                        if ui
                            .add_enabled(pending, egui::Button::new("Cancel"))
                            .clicked()
                        {
                            cancel = true;
                        }
                    });
                },
            );
            if waiting {
                ui.label("Generating…");
            }
            if !note.is_empty() {
                ui.label(note);
            }
        });
    app.generate.open = open;
    app.generate.prompt = prompt;
    app.generate.reference = reference;
    if cancel {
        app.cancel_generation();
    }
    if submit {
        app.submit_generation();
    }
}
