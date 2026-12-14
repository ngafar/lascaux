//! Image generation for desktop and CLI clients.
//!
//! The browser build of this crate has no HTTP client. OpenAI credentials stay
//! in the desktop and CLI processes, which read `OPENAI_API_KEY` when a request
//! starts. Nothing in this crate writes that value into a document, a command,
//! or a log line.

mod plan;

#[cfg(not(target_arch = "wasm32"))]
mod openai;

use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(not(target_arch = "wasm32"))]
pub use openai::OpenAiProvider;
pub use plan::{
    DocumentEpoch, PlanError, PlannedRaster, SkipReason, layer_name_from_prompt, output_size,
    plan_raster, target_still_valid,
};

/// What one generation asks of a provider.
///
/// `reference_png` is the flattened canvas captured when the request started.
/// Later edits to the document are not in these bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenerationRequest {
    pub prompt: String,
    pub reference_png: Option<Vec<u8>>,
    pub width: u32,
    pub height: u32,
}

/// Failure from a provider. Display text never includes an API key.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    #[error("OPENAI_API_KEY is not set")]
    Unavailable,
    #[error("generation was cancelled")]
    Cancelled,
    #[error("the image service returned a response that is not an image")]
    Malformed,
    #[error("{0}")]
    Failed(String),
}

/// One image provider. A second provider can implement this without changing callers.
pub trait ImageProvider {
    fn generate(
        &self,
        request: &GenerationRequest,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, ProviderError>;
}

/// Returns PNG bytes from a script, and records each request.
///
/// Automated tests use this. It does not read the network or the environment.
#[derive(Debug)]
pub struct ScriptedProvider {
    result: Result<Vec<u8>, ProviderError>,
    calls: std::sync::Mutex<Vec<GenerationRequest>>,
}

impl ScriptedProvider {
    pub fn new(result: Result<Vec<u8>, ProviderError>) -> Self {
        Self {
            result,
            calls: std::sync::Mutex::new(Vec::new()),
        }
    }

    pub fn calls(&self) -> Vec<GenerationRequest> {
        self.calls.lock().expect("scripted provider lock").clone()
    }
}

impl ImageProvider for ScriptedProvider {
    fn generate(
        &self,
        request: &GenerationRequest,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, ProviderError> {
        self.calls
            .lock()
            .expect("scripted provider lock")
            .push(request.clone());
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
