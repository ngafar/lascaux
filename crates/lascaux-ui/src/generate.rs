//! Generate panel. The network call belongs to the shell. This module captures
//! the document and inserts one layer when the image comes back.

use std::mem::replace;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use lascaux_engine::{Command, LayerId, png_bytes};
use lascaux_generate::{
    GenerationRequest, ModelDescriptor, PlanError, ProviderListing, SkipReason, check_request,
    layer_name_from_prompt, plan_raster,
};
use lascaux_studio::DocumentId;

use super::LascauxApp;
use super::dialogs::Modal;
use super::platform::{GenerationDone, GenerationReply};

pub(crate) struct GenerateUi {
    open: bool,
    pub(crate) prompt: String,
    pub(crate) reference: bool,
    /// Empty until the panel or a submit picks the first provider. Kept for this window.
    pub(crate) provider: String,
    /// Empty until the panel or a submit picks that provider's first model.
    pub(crate) model: String,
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
            provider: String::new(),
            model: String::new(),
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
        let catalog = self.platform.generation_providers();
        align_selection(
            &mut self.generate.provider,
            &mut self.generate.model,
            &catalog,
        );
        let Some(provider) = catalog
            .iter()
            .find(|provider| provider.id == self.generate.provider)
        else {
            self.reject_generation("Image generation is not available in this build.");
            return;
        };
        if let Some(message) = &provider.unavailable {
            self.reject_generation(message);
            return;
        }
        let Some(model) = provider
            .models
            .iter()
            .find(|model| model.id == self.generate.model)
        else {
            self.reject_generation("Choose a model.");
            return;
        };
        let prompt = self.generate.prompt.clone();
        if layer_name_from_prompt(&prompt).is_err() {
            self.reject_generation("Enter a prompt.");
            return;
        }
        let (width, height) = {
            let document = self.session().document();
            (document.width(), document.height())
        };
        // The checkbox remembers what the artist asked for. A model that cannot
        // use a reference, or that cannot run without one, adjusts this request only.
        let send_reference = effective_reference(
            self.generate.reference,
            model_allows_prompt(model),
            model_allows_reference(model),
        );
        let probe = GenerationRequest {
            prompt: prompt.clone(),
            reference_png: send_reference.then(Vec::new),
            width,
            height,
        };
        if let Err(error) = check_request(model, &probe) {
            self.reject_generation(&error.to_string());
            return;
        }
        let reference_png = if send_reference {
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
            self.generate.provider.clone(),
            self.generate.model.clone(),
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

fn align_selection(provider_id: &mut String, model_id: &mut String, catalog: &[ProviderListing]) {
    let provider = catalog.iter().find(|provider| provider.id == *provider_id);
    let Some(provider) = provider else {
        if let Some(first) = catalog.first() {
            *provider_id = first.id.clone();
            *model_id = first
                .models
                .first()
                .map(|model| model.id.clone())
                .unwrap_or_default();
        }
        return;
    };
    if !provider.models.iter().any(|model| model.id == *model_id) {
        *model_id = provider
            .models
            .first()
            .map(|model| model.id.clone())
            .unwrap_or_default();
    }
}

fn selected_model<'a>(
    catalog: &'a [ProviderListing],
    provider_id: &str,
    model_id: &str,
) -> Option<&'a ModelDescriptor> {
    catalog
        .iter()
        .find(|provider| provider.id == provider_id)
        .and_then(|provider| provider.models.iter().find(|model| model.id == model_id))
}

fn provider_label(catalog: &[ProviderListing], provider_id: &str) -> String {
    catalog
        .iter()
        .find(|provider| provider.id == provider_id)
        .map(|provider| provider.name.clone())
        .unwrap_or_else(|| provider_id.to_string())
}

fn model_label(catalog: &[ProviderListing], provider_id: &str, model_id: &str) -> String {
    selected_model(catalog, provider_id, model_id)
        .map(|model| model.name.clone())
        .unwrap_or_else(|| model_id.to_string())
}

fn model_allows_prompt(model: &ModelDescriptor) -> bool {
    model.capabilities.text_to_image
}

fn model_allows_reference(model: &ModelDescriptor) -> bool {
    model.capabilities.image_to_image && model.capabilities.max_reference_images >= 1
}

/// The request's reference flag. `preference` is what the artist last chose on
/// a model that can do either. A text-only model never sends the canvas. An
/// edit-only model always does. Neither case changes `preference`.
fn effective_reference(preference: bool, allows_prompt: bool, allows_reference: bool) -> bool {
    if !allows_reference {
        false
    } else if !allows_prompt {
        true
    } else {
        preference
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
    let mut provider_id = app.generate.provider.clone();
    let mut model_id = app.generate.model.clone();
    let busy = app.generate.is_busy();
    let waiting = app.generate.is_pending();
    let note = app.generate.note.clone();
    let catalog = app.platform.generation_providers();
    align_selection(&mut provider_id, &mut model_id, &catalog);
    let selected = selected_model(&catalog, &provider_id, &model_id);
    let unavailable = catalog
        .iter()
        .find(|provider| provider.id == provider_id)
        .and_then(|provider| provider.unavailable.clone());
    let allows_prompt = selected.is_some_and(model_allows_prompt);
    let allows_reference = selected.is_some_and(model_allows_reference);
    let can_choose_reference = allows_prompt && allows_reference;
    let mut shown_reference =
        effective_reference(app.generate.reference, allows_prompt, allows_reference);
    let mut submit = false;
    let mut cancel = false;
    egui::Window::new("Generate")
        .id(egui::Id::unique("lascaux-generate"))
        .collapsible(false)
        .resizable(true)
        .default_width(280.0)
        .open(&mut open)
        .show(ctx, |ui| {
            if catalog.is_empty() {
                ui.label("Image generation is not available in this build.");
            } else {
                ui.add_enabled_ui(!busy, |ui| {
                    let provider_before = provider_id.clone();
                    ui.label("Provider");
                    egui::ComboBox::from_id_salt("lascaux-generate-provider")
                        .selected_text(provider_label(&catalog, &provider_id))
                        .show_ui(ui, |ui| {
                            for provider in &catalog {
                                ui.selectable_value(
                                    &mut provider_id,
                                    provider.id.clone(),
                                    provider.name.clone(),
                                );
                            }
                        });
                    if provider_id != provider_before {
                        model_id.clear();
                        align_selection(&mut provider_id, &mut model_id, &catalog);
                    }
                    ui.label("Model");
                    egui::ComboBox::from_id_salt("lascaux-generate-model")
                        .selected_text(model_label(&catalog, &provider_id, &model_id))
                        .show_ui(ui, |ui| {
                            if let Some(provider) =
                                catalog.iter().find(|provider| provider.id == provider_id)
                            {
                                for model in &provider.models {
                                    ui.selectable_value(
                                        &mut model_id,
                                        model.id.clone(),
                                        model.name.clone(),
                                    );
                                }
                            }
                        });
                });
            }
            if let Some(message) = &unavailable {
                ui.label(message);
            }
            ui.label("Prompt");
            let inputs_ready = unavailable.is_none() && !catalog.is_empty();
            ui.add_enabled_ui(inputs_ready, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut prompt)
                        .desired_rows(3)
                        .hint_text("Describe the image"),
                );
                ui.add_enabled_ui(can_choose_reference, |ui| {
                    ui.checkbox(&mut shown_reference, "Use current canvas as reference");
                });
            });
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(inputs_ready && !busy, egui::Button::new("Generate"))
                    .clicked()
                {
                    submit = true;
                }
                if ui.add_enabled(busy, egui::Button::new("Cancel")).clicked() {
                    cancel = true;
                }
            });
            if waiting {
                ui.label("Generating…");
            }
            if !note.is_empty() {
                ui.label(note);
            }
        });
    app.generate.open = open;
    app.generate.prompt = prompt;
    if can_choose_reference {
        app.generate.reference = shown_reference;
    }
    app.generate.provider = provider_id;
    app.generate.model = model_id;
    if cancel {
        app.cancel_generation();
    }
    if submit {
        app.submit_generation();
    }
}
