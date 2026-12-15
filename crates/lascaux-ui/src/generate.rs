//! Generate panel. The network call belongs to the shell.
//!
//! A successful image stays a preview in this window until Apply as Layer or
//! Discard. The preview is not a document layer, so it is outside the project,
//! undo, and the studio snapshot. An active selection is captured when Generate
//! is pressed. Its coverage is applied once to the preview, and later selection
//! changes do not expand that result.

use std::mem::replace;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use lascaux_engine::{Command, CoverageMask, LayerId, Selection, png_bytes};
#[cfg(test)]
use lascaux_generate::active_selection_is_empty;
use lascaux_generate::{
    CaptureError, GenerationRequest, GenerationScope, ModelDescriptor, PlanError, ProviderListing,
    SkipReason, apply_coverage, capture_coverage, check_request, layer_name_from_prompt,
    live_coverage, plan_raster, scope_label_for,
};
use lascaux_studio::DocumentId;

use super::LascauxApp;
use super::dialogs::Modal;
use super::platform::{GenerationDone, GenerationReply};

pub(crate) struct GenerateUi {
    pub(crate) open: bool,
    pub(crate) prompt: String,
    pub(crate) reference: bool,
    /// Empty until the panel or a submit picks the first provider. Kept for this window.
    pub(crate) provider: String,
    /// Empty until the panel or a submit picks that provider's first model.
    pub(crate) model: String,
    pub(crate) note: String,
    activity: Activity,
    /// Live selection classified once per shared mask allocation.
    coverage: Option<LiveCoverageCache>,
}

struct LiveCoverageCache {
    mask: CoverageMask,
    label: &'static str,
    empty: bool,
}

enum Activity {
    Idle,
    /// One request is in flight. A second submit is ignored until it finishes.
    Pending(Pending),
    /// Cancel was requested. The worker has not returned, so another submit waits.
    Cancelling {
        id: u64,
        scope: GenerationScope,
    },
    /// The image is back. Review waits until the active gesture or dialog ends.
    Held(Held),
    /// A result is waiting for Apply as Layer or Discard.
    Preview(Preview),
}

const CANCELLED_IN_FLIGHT: &str =
    "Generation cancelled. The image service may still finish this request and charge for it.";
const CANCELLED_HELD: &str = "Generation cancelled. The image will not be inserted.";
const REVIEW_AFTER_GESTURE: &str =
    "The image will be ready to review when the current edit finishes.";
const PREVIEW_READY: &str = "Preview ready.";
const DISCARDED_PREVIEW: &str = "Discarded the preview.";
const INSERTED: &str = "Inserted a layer.";
const SIZE_CHANGED: &str = "The preview cannot be applied because the canvas size changed.";
const STUDIO_REPLACED: &str = "The generation was discarded because the studio was replaced.";
const EMPTY_SELECTION: &str = "The selection is empty.";

struct Pending {
    id: u64,
    document: DocumentId,
    above: LayerId,
    prompt: String,
    provider: String,
    model: String,
    width: u32,
    height: u32,
    cancel: Arc<AtomicBool>,
    epoch: u64,
    scope: GenerationScope,
    /// Partial coverage captured at submit. Shares the selection's allocation.
    mask: Option<CoverageMask>,
}

struct Held {
    id: u64,
    document: DocumentId,
    above: LayerId,
    prompt: String,
    provider: String,
    model: String,
    width: u32,
    height: u32,
    png: Vec<u8>,
    epoch: u64,
    scope: GenerationScope,
    mask: Option<CoverageMask>,
}

struct Preview {
    token: u64,
    document: DocumentId,
    above: LayerId,
    prompt: String,
    provider: String,
    model: String,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    pixels: Arc<Vec<[u8; 4]>>,
    name: String,
    /// Show Preview. The panel can be closed without losing this.
    visible: bool,
    opacity: f32,
    epoch: u64,
    /// Set while the target layer is gone or the canvas size no longer matches.
    problem: Option<String>,
    texture: Option<egui::TextureHandle>,
    /// Scope captured at submit. The pixels already include that coverage.
    scope: GenerationScope,
}

/// Drawn above the target layer. Absent for every other document.
#[derive(Clone)]
pub(crate) struct GenerationOverlay {
    pub token: u64,
    pub above: LayerId,
    pub pixels: Arc<Vec<[u8; 4]>>,
    pub opacity: f32,
}

struct Review {
    prompt: String,
    provider: String,
    model: String,
    visible: bool,
    opacity: f32,
    blocked: bool,
    texture: Option<egui::TextureHandle>,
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
            coverage: None,
        }
    }

    fn is_busy(&self) -> bool {
        !matches!(self.activity, Activity::Idle)
    }

    fn is_pending(&self) -> bool {
        matches!(self.activity, Activity::Pending(_))
    }

    fn request_locked(&self) -> bool {
        !matches!(self.activity, Activity::Idle | Activity::Preview(_))
    }

    fn can_cancel(&self) -> bool {
        matches!(
            self.activity,
            Activity::Pending(_) | Activity::Cancelling { .. } | Activity::Held(_)
        )
    }
}

impl LascauxApp {
    pub(crate) fn open_generate(&mut self) {
        if self.document_id.is_none() {
            return;
        }
        self.generate.open = true;
    }

    /// Scope the panel shows. Live before a request, captured once it starts.
    pub(crate) fn generation_scope_label(&self) -> &'static str {
        match &self.generate.activity {
            Activity::Idle => match self.document_id {
                Some(_) => scope_label_for(self.session().selection()),
                None => GenerationScope::EntireCanvas.label(),
            },
            Activity::Pending(pending) => pending.scope.label(),
            Activity::Cancelling { scope, .. } => scope.label(),
            Activity::Held(held) => held.scope.label(),
            Activity::Preview(preview) => preview.scope.label(),
        }
    }

    /// An empty active selection cannot start a provider request.
    #[cfg(test)]
    pub(crate) fn selection_blocks_generation(&self) -> bool {
        self.document_id.is_some() && active_selection_is_empty(self.session().selection())
    }

    /// Scope label and whether the empty-selection warning should show.
    ///
    /// The live mask is classified once and reused until its allocation
    /// changes. The warning is only for an idle panel, where Generate can
    /// start a request. A preview keeps the captured scope, so an empty
    /// selection made later does not call that preview invalid.
    pub(crate) fn panel_scope(&mut self) -> (&'static str, bool) {
        let (label, empty) = self.cached_live_coverage();
        if matches!(self.generate.activity, Activity::Idle) {
            (label, empty)
        } else {
            (self.generation_scope_label(), false)
        }
    }

    fn cached_live_coverage(&mut self) -> (&'static str, bool) {
        if self.document_id.is_none() {
            self.generate.coverage = None;
            return (GenerationScope::EntireCanvas.label(), false);
        }
        let selection = self.session().selection().clone();
        let Selection::Active(mask) = &selection else {
            self.generate.coverage = None;
            return (GenerationScope::EntireCanvas.label(), false);
        };
        if let Some(cached) = &self.generate.coverage
            && cached.mask.shares_allocation(mask)
        {
            return (cached.label, cached.empty);
        }
        let live = live_coverage(&selection);
        self.generate.coverage = Some(LiveCoverageCache {
            mask: mask.clone(),
            label: live.label,
            empty: live.empty,
        });
        (live.label, live.empty)
    }

    #[cfg(test)]
    pub(crate) fn cached_live_allocation(&self) -> Option<usize> {
        self.generate
            .coverage
            .as_ref()
            .map(|cached| cached.mask.allocation())
    }

    /// Allocation of a mask still waiting to be applied, when it shares the selection.
    #[cfg(test)]
    pub(crate) fn captured_mask_allocation(&self) -> Option<usize> {
        let mask = match &self.generate.activity {
            Activity::Pending(pending) => pending.mask.as_ref(),
            Activity::Held(held) => held.mask.as_ref(),
            Activity::Idle | Activity::Cancelling { .. } | Activity::Preview(_) => None,
        };
        mask.map(CoverageMask::allocation)
    }

    /// Overlay for `document` when the panel is open and Show Preview is on.
    pub(crate) fn canvas_overlay(&self, document: DocumentId) -> Option<GenerationOverlay> {
        let Activity::Preview(preview) = &self.generate.activity else {
            return None;
        };
        if !self.generate.open
            || !preview.visible
            || preview.problem.is_some()
            || preview.document != document
        {
            return None;
        }
        Some(GenerationOverlay {
            token: preview.token,
            above: preview.above,
            pixels: Arc::clone(&preview.pixels),
            opacity: preview.opacity,
        })
    }

    pub(crate) fn set_preview_opacity(&mut self, opacity: f32) {
        let Activity::Preview(preview) = &mut self.generate.activity else {
            return;
        };
        preview.opacity = opacity.clamp(0.0, 1.0);
    }

    pub(crate) fn set_preview_visible(&mut self, visible: bool) {
        let Activity::Preview(preview) = &mut self.generate.activity else {
            return;
        };
        preview.visible = visible;
    }

    pub(crate) fn submit_generation(&mut self) {
        // One generation or preview at a time, including an image waiting out a gesture.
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
        let captured = match capture_coverage(self.session().selection()) {
            Ok(captured) => captured,
            Err(CaptureError::EmptySelection) => {
                self.reject_generation(EMPTY_SELECTION);
                return;
            }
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
            provider: self.generate.provider.clone(),
            model: self.generate.model.clone(),
            width,
            height,
            cancel: Arc::clone(&cancel),
            epoch: self.studio_epoch,
            scope: captured.scope,
            mask: captured.mask,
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
                self.generate.activity = Activity::Cancelling {
                    id: pending.id,
                    scope: pending.scope,
                };
                self.generate.note = CANCELLED_IN_FLIGHT.to_string();
            }
            Activity::Held(_) => {
                self.generate.note = CANCELLED_HELD.to_string();
            }
            Activity::Cancelling { id, scope } => {
                self.generate.activity = Activity::Cancelling { id, scope };
            }
            Activity::Preview(preview) => {
                self.generate.activity = Activity::Preview(preview);
            }
            Activity::Idle => {}
        }
    }

    /// Drops a preview or a held image because the studio was replaced.
    pub(crate) fn drop_preview_for_replaced_studio(&mut self) {
        if matches!(
            self.generate.activity,
            Activity::Preview(_) | Activity::Held(_)
        ) {
            self.generate.activity = Activity::Idle;
            self.generate.note = STUDIO_REPLACED.to_string();
        }
    }

    /// Closing the target document releases a preview or a held image.
    pub(crate) fn release_generation_for(&mut self, document: DocumentId) -> Option<String> {
        let targeted = match &self.generate.activity {
            Activity::Preview(preview) => preview.document == document,
            Activity::Held(held) => held.document == document,
            _ => false,
        };
        if !targeted {
            return None;
        }
        self.generate.activity = Activity::Idle;
        let message = skip_message(SkipReason::StaleDocument).to_string();
        self.generate.note = message.clone();
        Some(message)
    }

    pub(crate) fn receive_generation(&mut self) {
        while let Ok(done) = self.gen_events.try_recv() {
            self.complete_generation(done);
        }
    }

    /// Recomputes whether the current preview can still be applied.
    pub(crate) fn refresh_generation_preview(&mut self) {
        let Activity::Preview(preview) = &self.generate.activity else {
            return;
        };
        if preview.epoch != self.studio_epoch {
            self.generate.activity = Activity::Idle;
            self.generate.note = STUDIO_REPLACED.to_string();
            return;
        }
        let document = preview.document;
        if !self.studio.is_open(document) {
            self.generate.activity = Activity::Idle;
            let message = skip_message(SkipReason::StaleDocument).to_string();
            self.generate.note = message.clone();
            self.set_context_status(document, message);
            return;
        }
        let Activity::Preview(preview) = &self.generate.activity else {
            return;
        };
        let problem = self.preview_problem(preview);
        let Activity::Preview(preview) = &mut self.generate.activity else {
            return;
        };
        if preview.problem.as_deref() == problem {
            return;
        }
        let previous = preview.problem.clone();
        preview.problem = problem.map(str::to_string);
        let document = preview.document;
        if let Some(message) = problem {
            self.generate.note = message.to_string();
            self.set_context_status(document, message.to_string());
        } else {
            self.generate.note = PREVIEW_READY.to_string();
            if let Some(previous) = previous
                && self
                    .contexts
                    .get(&document)
                    .is_some_and(|context| context.status == previous)
            {
                self.set_context_status(document, String::new());
            }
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
        if let Activity::Cancelling { id, .. } = self.generate.activity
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
                STUDIO_REPLACED.to_string()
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
        self.present_held(Held {
            id: pending.id,
            document: pending.document,
            above: pending.above,
            prompt: pending.prompt,
            provider: pending.provider,
            model: pending.model,
            width: pending.width,
            height: pending.height,
            png,
            epoch: pending.epoch,
            scope: pending.scope,
            mask: pending.mask,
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
        self.present_held(held);
    }

    fn present_held(&mut self, held: Held) {
        if held.epoch != self.studio_epoch {
            self.generate.note = STUDIO_REPLACED.to_string();
            return;
        }
        if self.edit_in_progress() {
            self.generate.activity = Activity::Held(held);
            self.generate.note = REVIEW_AFTER_GESTURE.to_string();
            return;
        }
        self.open_preview(held);
    }

    fn edit_in_progress(&self) -> bool {
        self.painting.is_drawing()
            || self.selecting.is_gesturing()
            || !matches!(self.modal, Modal::None)
    }

    fn open_preview(&mut self, held: Held) {
        if held.epoch != self.studio_epoch {
            self.generate.note = STUDIO_REPLACED.to_string();
            return;
        }
        if !self.studio.is_open(held.document) {
            self.generate.activity = Activity::Idle;
            self.reject_generation(skip_message(SkipReason::StaleDocument));
            return;
        }
        let mut planned = match plan_raster(&held.prompt, &held.png, held.width, held.height) {
            Ok(planned) => planned,
            Err(error) => {
                self.reject_generation(plan_message(error));
                return;
            }
        };
        if let Some(mask) = &held.mask {
            // Once, into the stored raster. Later frames reuse these pixels.
            if apply_coverage(&mut planned.pixels, planned.width, planned.height, mask).is_err() {
                self.reject_generation(plan_message(PlanError::MalformedImage));
                return;
            }
        }
        let mut preview = Preview {
            token: held.id,
            document: held.document,
            above: held.above,
            prompt: held.prompt,
            provider: held.provider,
            model: held.model,
            x: planned.x,
            y: planned.y,
            width: planned.width,
            height: planned.height,
            pixels: Arc::new(planned.pixels),
            name: planned.name,
            visible: true,
            opacity: 1.0,
            epoch: held.epoch,
            problem: None,
            texture: None,
            scope: held.scope,
        };
        let problem = self.preview_problem(&preview).map(str::to_string);
        if let Some(message) = &problem {
            self.generate.note = message.clone();
            self.set_context_status(preview.document, message.clone());
        } else {
            self.generate.note = PREVIEW_READY.to_string();
        }
        preview.problem = problem;
        self.generate.activity = Activity::Preview(preview);
    }

    fn preview_problem(&self, preview: &Preview) -> Option<&'static str> {
        let session = self.studio.session(preview.document).ok()?;
        let document = session.document();
        if !document.layer_ids().any(|id| id == preview.above) {
            return Some(skip_message(SkipReason::MissingLayer));
        }
        if document.width() != preview.width || document.height() != preview.height {
            return Some(SIZE_CHANGED);
        }
        None
    }

    pub(crate) fn discard_preview(&mut self) {
        if !matches!(self.generate.activity, Activity::Preview(_)) {
            return;
        }
        self.generate.activity = Activity::Idle;
        self.generate.note = DISCARDED_PREVIEW.to_string();
    }

    pub(crate) fn apply_preview(&mut self) {
        self.refresh_generation_preview();
        let Activity::Preview(preview) = &self.generate.activity else {
            return;
        };
        if preview.problem.is_some() {
            return;
        }
        let Activity::Preview(preview) = replace(&mut self.generate.activity, Activity::Idle)
        else {
            return;
        };
        let document = preview.document;
        if !self.studio.is_open(document) {
            self.reject_generation(skip_message(SkipReason::StaleDocument));
            return;
        }
        let (before, revision) = {
            let session = self
                .studio
                .session(document)
                .expect("the targeted document is open");
            let ids = session.document().layer_ids().collect::<Vec<_>>();
            (ids, session.revision())
        };
        if self.document_id == Some(document) {
            self.clear_drafts();
        }
        let pixels = preview.pixels.as_ref().clone();
        if let Err(error) = self.studio.execute(
            document,
            Command::InsertRasterLayer {
                above: preview.above,
                x: preview.x,
                y: preview.y,
                width: preview.width,
                height: preview.height,
                pixels,
                name: preview.name.clone(),
                opacity: preview.opacity,
            },
        ) {
            let message = error.to_string();
            self.set_context_status(document, message.clone());
            self.generate.note = message;
            self.generate.activity = Activity::Preview(preview);
            return;
        }
        let (changed, added) = {
            let session = self
                .studio
                .session(document)
                .expect("the targeted document is open");
            let added = session
                .document()
                .layer_ids()
                .find(|id| !before.contains(id));
            (session.revision() != revision, added)
        };
        if !changed {
            self.generate.activity = Activity::Preview(preview);
            return;
        }
        self.mark_art();
        if let Some(added) = added
            && let Some(context) = self.contexts.get_mut(&document)
        {
            context.active = added;
            context.name_draft = None;
            context.opacity_draft = None;
            context.status.clear();
        }
        self.generate.note = INSERTED.to_string();
    }

    fn preview_review(&mut self, ctx: &egui::Context) -> Option<Review> {
        let Activity::Preview(preview) = &mut self.generate.activity else {
            return None;
        };
        if preview.texture.is_none() {
            let limit =
                u32::try_from(ctx.input(|input| input.max_texture_side)).unwrap_or(u32::MAX);
            let (width, height, pixels) = thumbnail_pixels(
                preview.pixels.as_slice(),
                preview.width,
                preview.height,
                limit.min(THUMBNAIL_MAX_SIDE),
            );
            let mut bytes = Vec::with_capacity(pixels.len() * 4);
            for pixel in &pixels {
                bytes.extend_from_slice(pixel);
            }
            let image =
                egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &bytes);
            preview.texture = Some(ctx.load_texture(
                "lascaux-generation-preview",
                image,
                egui::TextureOptions::NEAREST,
            ));
        }
        let Activity::Preview(preview) = &self.generate.activity else {
            return None;
        };
        Some(Review {
            prompt: preview.prompt.clone(),
            provider: preview.provider.clone(),
            model: preview.model.clone(),
            visible: preview.visible,
            opacity: preview.opacity,
            blocked: preview.problem.is_some(),
            texture: preview.texture.clone(),
        })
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

/// Longest side of the panel thumbnail. The canvas overlay stays full resolution.
const THUMBNAIL_MAX_SIDE: u32 = 512;

/// Nearest-neighbor thumbnail. Both sides stay within `limit`, and a small image is kept.
fn thumbnail_pixels(
    pixels: &[[u8; 4]],
    width: u32,
    height: u32,
    limit: u32,
) -> (u32, u32, Vec<[u8; 4]>) {
    let (dst_width, dst_height) = thumbnail_size(width, height, limit);
    if dst_width == width && dst_height == height {
        return (dst_width, dst_height, pixels.to_vec());
    }
    let mut dst = Vec::with_capacity(dst_width as usize * dst_height as usize);
    for y in 0..dst_height {
        let src_y = (u64::from(y) * u64::from(height) / u64::from(dst_height)) as u32;
        let row = src_y as usize * width as usize;
        for x in 0..dst_width {
            let src_x = (u64::from(x) * u64::from(width) / u64::from(dst_width)) as u32;
            dst.push(pixels[row + src_x as usize]);
        }
    }
    (dst_width, dst_height, dst)
}

fn thumbnail_size(width: u32, height: u32, limit: u32) -> (u32, u32) {
    let limit = limit.max(1);
    let width = width.max(1);
    let height = height.max(1);
    let long = width.max(height);
    if long <= limit {
        return (width, height);
    }
    let dst_width = (u64::from(width) * u64::from(limit) / u64::from(long)).max(1) as u32;
    let dst_height = (u64::from(height) * u64::from(limit) / u64::from(long)).max(1) as u32;
    (dst_width.min(limit), dst_height.min(limit))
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
    app.refresh_generation_preview();
    if !app.generate.open {
        return;
    }
    let mut open = app.generate.open;
    let mut prompt = app.generate.prompt.clone();
    let mut provider_id = app.generate.provider.clone();
    let mut model_id = app.generate.model.clone();
    let busy = app.generate.is_busy();
    let locked = app.generate.request_locked();
    let waiting = app.generate.is_pending();
    let can_cancel = app.generate.can_cancel();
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
    let review = app.preview_review(ctx);
    let (scope_label, selection_empty) = app.panel_scope();
    let mut shown_preview = review.as_ref().is_some_and(|review| review.visible);
    let mut opacity_percent = review
        .as_ref()
        .map(|review| review.opacity * 100.0)
        .unwrap_or(100.0);
    let mut submit = false;
    let mut cancel = false;
    let mut apply = false;
    let mut discard = false;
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
                ui.add_enabled_ui(!locked, |ui| {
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
            ui.add_enabled_ui(inputs_ready && !locked, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut prompt)
                        .desired_rows(3)
                        .hint_text("Describe the image"),
                );
                ui.add_enabled_ui(can_choose_reference, |ui| {
                    ui.checkbox(&mut shown_reference, "Use current canvas as reference");
                });
            });
            ui.label(scope_label);
            if selection_empty {
                ui.label(EMPTY_SELECTION);
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        inputs_ready && !busy && !selection_empty,
                        egui::Button::new("Generate"),
                    )
                    .clicked()
                {
                    submit = true;
                }
                if ui
                    .add_enabled(can_cancel, egui::Button::new("Cancel"))
                    .clicked()
                {
                    cancel = true;
                }
            });
            if waiting {
                ui.label("Generating…");
            }
            if let Some(review) = &review {
                ui.separator();
                if let Some(texture) = &review.texture {
                    ui.add(
                        egui::Image::new((texture.id(), texture.resolution_vec2()))
                            .max_width(220.0),
                    );
                }
                ui.label(review.prompt.as_str());
                ui.label(format!(
                    "{} / {}",
                    provider_label(&catalog, &review.provider),
                    model_label(&catalog, &review.provider, &review.model)
                ));
                ui.checkbox(&mut shown_preview, "Show Preview");
                ui.label("Opacity");
                ui.add(egui::Slider::new(&mut opacity_percent, 0.0..=100.0).suffix("%"));
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!review.blocked, egui::Button::new("Apply as Layer"))
                        .clicked()
                    {
                        apply = true;
                    }
                    if ui.button("Discard").clicked() {
                        discard = true;
                    }
                });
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
    if review.is_some() {
        app.set_preview_visible(shown_preview);
        app.set_preview_opacity(opacity_percent / 100.0);
    }
    if cancel {
        app.cancel_generation();
    }
    if discard {
        app.discard_preview();
    }
    if apply {
        app.apply_preview();
    }
    if submit {
        app.submit_generation();
    }
}

#[cfg(test)]
mod tests {
    use super::{thumbnail_pixels, thumbnail_size};

    #[test]
    fn thumbnail_keeps_a_small_image_and_bounds_the_long_side() {
        let pixels = vec![
            [1, 2, 3, 4],
            [5, 6, 7, 8],
            [9, 10, 11, 12],
            [13, 14, 15, 16],
        ];
        assert_eq!(thumbnail_size(2, 2, 512), (2, 2));
        let (width, height, out) = thumbnail_pixels(&pixels, 2, 2, 512);
        assert_eq!((width, height), (2, 2));
        assert_eq!(out, pixels);

        assert_eq!(thumbnail_size(3000, 1000, 512), (512, 170));
        assert_eq!(thumbnail_size(1000, 3000, 512), (170, 512));
        assert_eq!(thumbnail_size(8000, 8000, 256), (256, 256));

        let mut wide = vec![[0, 0, 0, 255]; 8 * 2];
        wide[0] = [1, 0, 0, 255];
        wide[6] = [0, 0, 9, 255];
        let (width, height, out) = thumbnail_pixels(&wide, 8, 2, 4);
        assert_eq!((width, height), (4, 1));
        assert_eq!(out[0], [1, 0, 0, 255]);
        assert_eq!(out[3], [0, 0, 9, 255]);
    }
}
