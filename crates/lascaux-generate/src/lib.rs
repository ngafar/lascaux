//! Image generation for desktop and CLI clients.
//!
//! A [`ProviderRegistry`] lists built-in providers. Callers choose a provider
//! and a model, then hand the canvas to that provider. Request formatting,
//! credentials, and service sizes stay inside the provider. The browser build
//! of this crate has no HTTP client. Credentials stay in the desktop and CLI
//! processes, which read `OPENAI_API_KEY` or `GEMINI_API_KEY` when a request
//! starts. Nothing in this crate writes that value into a document, a command,
//! or a log line.

mod gemini;
mod openai;
mod plan;
mod registry;

pub use gemini::GeminiProvider;
pub use openai::OpenAiProvider;
pub use plan::{
    CaptureError, CapturedCoverage, DocumentEpoch, GenerationScope, LiveCoverage, PlanError,
    PlannedRaster, SkipReason, active_selection_is_empty, apply_coverage, capture_coverage,
    layer_name_from_prompt, live_coverage, plan_raster, scope_label_for, target_still_valid,
};
pub use registry::{ProviderListing, ProviderRegistry, check_request, generate_with};

use std::sync::atomic::{AtomicBool, Ordering};

/// What one generation asks of a provider.
///
/// `width` and `height` are the canvas size. A provider maps that size onto
/// whatever its model accepts. `reference_png` is the flattened canvas captured
/// when the request started. Later edits to the document are not in these bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenerationRequest {
    pub prompt: String,
    pub reference_png: Option<Vec<u8>>,
    pub width: u32,
    pub height: u32,
}

/// What a model can do.
///
/// A new kind of request adds a field here. Fields that nothing checks stay out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelCapabilities {
    pub text_to_image: bool,
    pub image_to_image: bool,
    /// Reference images one request may attach. Zero when the model ignores them.
    pub max_reference_images: u32,
}

/// One model a provider can run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelDescriptor {
    /// Stable id used by the CLI and by saved selections in one session.
    pub id: String,
    pub name: String,
    pub capabilities: ModelCapabilities,
}

/// Failure from a provider. Display text never includes an API key.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// The provider is registered but cannot run, for example because a key is missing.
    #[error("{0}")]
    Unavailable(String),
    #[error("unknown provider {0}")]
    UnknownProvider(String),
    #[error("unknown model {0}")]
    UnknownModel(String),
    /// The selected model cannot perform this request.
    #[error("{0}")]
    Unsupported(String),
    #[error("generation was cancelled")]
    Cancelled,
    #[error("the image service returned a response that is not an image")]
    Malformed,
    #[error("{0}")]
    Failed(String),
}

/// One image provider.
///
/// A new built-in implements this and registers itself. Desktop, CLI, and the
/// document engine do not gain provider-specific branches for that.
pub trait ImageProvider: Send + Sync {
    fn id(&self) -> &str;
    fn display_name(&self) -> &str;
    fn models(&self) -> &[ModelDescriptor];
    /// Configuration that blocks every model, such as a missing credential.
    fn availability(&self) -> Result<(), ProviderError>;
    fn generate(
        &self,
        model: &str,
        request: &GenerationRequest,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, ProviderError>;
}

/// One request the scripted provider accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedGeneration {
    pub model: String,
    pub request: GenerationRequest,
}

/// Returns PNG bytes from a script, and records each request.
///
/// Automated tests use this. It does not read the network or the environment.
#[derive(Debug)]
pub struct ScriptedProvider {
    id: String,
    name: String,
    models: Vec<ModelDescriptor>,
    unavailable: Option<String>,
    result: Result<Vec<u8>, ProviderError>,
    calls: std::sync::Mutex<Vec<RecordedGeneration>>,
}

impl ScriptedProvider {
    /// One model that accepts a prompt and a reference image.
    ///
    /// It allows four reference images. OpenAI's built-in model allows one.
    pub fn new(result: Result<Vec<u8>, ProviderError>) -> Self {
        Self::with_models(
            "scripted",
            "Scripted",
            vec![ModelDescriptor {
                id: "scripted".to_string(),
                name: "Scripted".to_string(),
                capabilities: ModelCapabilities {
                    text_to_image: true,
                    image_to_image: true,
                    max_reference_images: 4,
                },
            }],
            result,
        )
    }

    /// Text-only and edit-only models, registered under the id `scripted`.
    ///
    /// `scripted-prompt` does not accept a reference. `scripted-edit` does not
    /// generate from a prompt alone and accepts two reference images. OpenAI's
    /// model does both and accepts one.
    pub fn contrasting(result: Result<Vec<u8>, ProviderError>) -> Self {
        Self::with_models(
            "scripted",
            "Scripted",
            vec![
                ModelDescriptor {
                    id: "scripted-prompt".to_string(),
                    name: "Scripted Prompt".to_string(),
                    capabilities: ModelCapabilities {
                        text_to_image: true,
                        image_to_image: false,
                        max_reference_images: 0,
                    },
                },
                ModelDescriptor {
                    id: "scripted-edit".to_string(),
                    name: "Scripted Edit".to_string(),
                    capabilities: ModelCapabilities {
                        text_to_image: false,
                        image_to_image: true,
                        max_reference_images: 2,
                    },
                },
            ],
            result,
        )
    }

    pub fn with_models(
        id: impl Into<String>,
        name: impl Into<String>,
        models: Vec<ModelDescriptor>,
        result: Result<Vec<u8>, ProviderError>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            models,
            unavailable: None,
            result,
            calls: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Reports `reason` from [`ImageProvider::availability`] and from generation.
    pub fn unavailable(mut self, reason: impl Into<String>) -> Self {
        self.unavailable = Some(reason.into());
        self
    }

    pub fn calls(&self) -> Vec<RecordedGeneration> {
        self.calls.lock().expect("scripted provider lock").clone()
    }
}

impl ImageProvider for ScriptedProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn display_name(&self) -> &str {
        &self.name
    }

    fn models(&self) -> &[ModelDescriptor] {
        &self.models
    }

    fn availability(&self) -> Result<(), ProviderError> {
        match &self.unavailable {
            Some(reason) => Err(ProviderError::Unavailable(reason.clone())),
            None => Ok(()),
        }
    }

    fn generate(
        &self,
        model: &str,
        request: &GenerationRequest,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, ProviderError> {
        self.availability()?;
        if !self.models.iter().any(|candidate| candidate.id == model) {
            return Err(ProviderError::UnknownModel(model.to_string()));
        }
        self.calls
            .lock()
            .expect("scripted provider lock")
            .push(RecordedGeneration {
                model: model.to_string(),
                request: request.clone(),
            });
        if cancel.load(Ordering::Relaxed) {
            return Err(ProviderError::Cancelled);
        }
        self.result.clone()
    }
}

/// Removes `secret` from text that might be shown to the user.
pub fn redact(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        return text.to_string();
    }
    text.replace(secret, "[redacted]")
}
