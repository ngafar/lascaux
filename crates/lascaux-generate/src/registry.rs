//! Built-in providers. Desktop and CLI resolve a request through here.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{GenerationRequest, ImageProvider, ModelCapabilities, ModelDescriptor, ProviderError};

/// A provider and its models, as a shell can show them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderListing {
    pub id: String,
    pub name: String,
    /// Present when the provider cannot run. The text is safe to show.
    pub unavailable: Option<String>,
    pub models: Vec<ModelDescriptor>,
}

/// The providers a process can generate with.
///
/// [`ProviderRegistry::builtin`] is the process list. Tests add another
/// provider with [`ProviderRegistry::register`]. The first provider and its
/// first model are the defaults.
pub struct ProviderRegistry {
    providers: Vec<Arc<dyn ImageProvider>>,
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self {
            providers: Vec::new(),
        }
    }

    /// OpenAI, then Gemini. OpenAI stays first, so it remains the default.
    /// The browser entry cannot call the network.
    pub fn builtin() -> Self {
        let mut registry = Self::new();
        registry.register(Arc::new(crate::OpenAiProvider::builtin()));
        registry.register(Arc::new(crate::GeminiProvider::builtin()));
        registry
    }

    pub fn register(&mut self, provider: Arc<dyn ImageProvider>) {
        self.providers.push(provider);
    }

    pub fn list(&self) -> Vec<ProviderListing> {
        self.providers
            .iter()
            .map(|provider| ProviderListing {
                id: provider.id().to_string(),
                name: provider.display_name().to_string(),
                unavailable: provider.availability().err().map(|error| error.to_string()),
                models: provider.models().to_vec(),
            })
            .collect()
    }

    /// Text for `lascaux-cli providers`.
    pub fn describe(&self) -> String {
        let mut lines = Vec::new();
        for provider in self.list() {
            match &provider.unavailable {
                Some(reason) => {
                    lines.push(format!(
                        "{} {} unavailable: {reason}",
                        provider.id, provider.name
                    ));
                }
                None => lines.push(format!("{} {} ready", provider.id, provider.name)),
            }
            for model in &provider.models {
                lines.push(format!(
                    "  {} {} {}",
                    model.id,
                    model.name,
                    capability_summary(model.capabilities)
                ));
            }
        }
        lines.join("\n")
    }

    /// Resolves ids, checks availability, and checks model capabilities.
    ///
    /// `None` selects the first provider and its first model.
    pub fn prepare<'a>(
        &'a self,
        provider_id: Option<&str>,
        model_id: Option<&str>,
        request: &GenerationRequest,
    ) -> Result<Prepared<'a>, ProviderError> {
        let provider = match provider_id {
            Some(id) => self
                .providers
                .iter()
                .find(|provider| provider.id() == id)
                .map(Arc::as_ref)
                .ok_or_else(|| ProviderError::UnknownProvider(id.to_string()))?,
            None => self.providers.first().map(Arc::as_ref).ok_or_else(|| {
                ProviderError::Unavailable("no image provider is registered".to_string())
            })?,
        };
        let model = match model_id {
            Some(id) => provider
                .models()
                .iter()
                .find(|model| model.id == id)
                .ok_or_else(|| ProviderError::UnknownModel(id.to_string()))?,
            None => provider.models().first().ok_or_else(|| {
                ProviderError::Unavailable(format!("{} has no models", provider.display_name()))
            })?,
        };
        provider.availability()?;
        check_request(model, request)?;
        Ok(Prepared { provider, model })
    }
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// A provider and model that can run `request`.
pub struct Prepared<'a> {
    pub provider: &'a dyn ImageProvider,
    pub model: &'a ModelDescriptor,
}

/// Rejects a prompt or a reference the model does not advertise.
pub fn check_request(
    model: &ModelDescriptor,
    request: &GenerationRequest,
) -> Result<(), ProviderError> {
    let references = u32::from(request.reference_png.is_some());
    if references == 0 {
        if model.capabilities.text_to_image {
            return Ok(());
        }
        return Err(ProviderError::Unsupported(format!(
            "{} does not generate from a prompt alone",
            model.name
        )));
    }
    if !model.capabilities.image_to_image || model.capabilities.max_reference_images == 0 {
        return Err(ProviderError::Unsupported(format!(
            "{} does not accept a reference image",
            model.name
        )));
    }
    if references > model.capabilities.max_reference_images {
        return Err(ProviderError::Unsupported(format!(
            "{} accepts at most {} reference images",
            model.name, model.capabilities.max_reference_images
        )));
    }
    Ok(())
}

/// Runs one request on the provider and model `prepare` would select.
pub fn generate_with(
    registry: &ProviderRegistry,
    provider_id: Option<&str>,
    model_id: Option<&str>,
    request: &GenerationRequest,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, ProviderError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(ProviderError::Cancelled);
    }
    let prepared = registry.prepare(provider_id, model_id, request)?;
    prepared
        .provider
        .generate(&prepared.model.id, request, cancel)
}

fn capability_summary(capabilities: ModelCapabilities) -> String {
    let mut parts = Vec::new();
    if capabilities.text_to_image {
        parts.push("text-to-image");
    }
    if capabilities.image_to_image {
        parts.push("image-to-image");
    }
    let mut text = parts.join(", ");
    if capabilities.max_reference_images > 0 {
        if !text.is_empty() {
            text.push_str(", ");
        }
        text.push_str(&format!("references {}", capabilities.max_reference_images));
    }
    if text.is_empty() {
        "no generation".to_string()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use super::*;
    use crate::{ModelCapabilities, ModelDescriptor, ScriptedProvider};

    fn canvas(reference: bool) -> GenerationRequest {
        GenerationRequest {
            prompt: "a red circle".to_string(),
            reference_png: reference.then(|| vec![1, 2, 3]),
            width: 4,
            height: 2,
        }
    }

    #[test]
    fn the_scripted_provider_is_a_second_builtin_with_different_capabilities() {
        let scripted = Arc::new(ScriptedProvider::contrasting(Ok(b"png-bytes".to_vec())));
        let mut registry = ProviderRegistry::builtin();
        registry.register(Arc::clone(&scripted) as Arc<dyn ImageProvider>);

        let listed = registry.list();
        assert_eq!(listed.len(), 3);
        assert_eq!(listed[0].id, "openai");
        assert_eq!(listed[0].name, "OpenAI");
        assert_eq!(listed[0].models[0].id, "gpt-image-2.5-flare");
        let openai = listed[0].models[0].capabilities;
        assert!(openai.text_to_image && openai.image_to_image);
        assert_eq!(openai.max_reference_images, 1);

        assert_eq!(listed[1].id, "gemini");
        assert_eq!(listed[1].models[0].id, "gemini-nano-banana-3");

        assert_eq!(listed[2].id, "scripted");
        let prompt = &listed[2].models[0];
        let edit = &listed[2].models[1];
        assert_eq!(prompt.id, "scripted-prompt");
        assert!(prompt.capabilities.text_to_image);
        assert!(!prompt.capabilities.image_to_image);
        assert_eq!(prompt.capabilities.max_reference_images, 0);
        assert_eq!(edit.id, "scripted-edit");
        assert!(!edit.capabilities.text_to_image);
        assert!(edit.capabilities.image_to_image);
        assert_eq!(edit.capabilities.max_reference_images, 2);
        assert_ne!(prompt.capabilities, openai);
        assert_ne!(edit.capabilities, openai);

        let described = registry.describe();
        assert!(described.contains("openai OpenAI"), "{described}");
        assert!(described.contains("gpt-image-2.5-flare"), "{described}");
        assert!(described.contains("gemini Gemini"), "{described}");
        assert!(described.contains("gemini-nano-banana-3"), "{described}");
        assert!(described.contains("scripted-edit"), "{described}");
        assert!(described.contains("references 2"), "{described}");

        let prompt_only = canvas(false);
        assert!(matches!(
            registry.prepare(Some("missing"), None, &prompt_only),
            Err(ProviderError::UnknownProvider(id)) if id == "missing"
        ));
        assert!(matches!(
            registry.prepare(Some("scripted"), Some("missing"), &prompt_only),
            Err(ProviderError::UnknownModel(id)) if id == "missing"
        ));
        assert!(matches!(
            registry.prepare(None, Some("not-a-model"), &prompt_only),
            Err(ProviderError::UnknownModel(_))
        ));

        let with_reference = canvas(true);
        let Err(rejected) =
            registry.prepare(Some("scripted"), Some("scripted-prompt"), &with_reference)
        else {
            panic!("a text-only model accepted a reference");
        };
        assert!(
            rejected.to_string().contains("does not accept a reference"),
            "{rejected}"
        );
        assert!(scripted.calls().is_empty());
        let Err(needs_image) =
            registry.prepare(Some("scripted"), Some("scripted-edit"), &prompt_only)
        else {
            panic!("an edit-only model accepted a prompt alone");
        };
        assert!(
            needs_image
                .to_string()
                .contains("does not generate from a prompt alone"),
            "{needs_image}"
        );

        let png = generate_with(
            &registry,
            Some("scripted"),
            Some("scripted-prompt"),
            &prompt_only,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(png, b"png-bytes");
        let recorded = &scripted.calls()[0];
        assert_eq!(recorded.model, "scripted-prompt");
        assert_eq!((recorded.request.width, recorded.request.height), (4, 2));
        assert!(recorded.request.reference_png.is_none());

        generate_with(
            &registry,
            Some("scripted"),
            Some("scripted-edit"),
            &with_reference,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(scripted.calls()[1].model, "scripted-edit");
        assert!(scripted.calls()[1].request.reference_png.is_some());

        let cancelled = generate_with(
            &registry,
            Some("scripted"),
            Some("scripted-prompt"),
            &prompt_only,
            &AtomicBool::new(true),
        )
        .unwrap_err();
        assert_eq!(cancelled, ProviderError::Cancelled);
        assert_eq!(scripted.calls().len(), 2);

        match registry.prepare(None, None, &prompt_only) {
            Ok(prepared) => {
                assert_eq!(prepared.provider.id(), "openai");
                assert_eq!(prepared.model.id, "gpt-image-2.5-flare");
            }
            Err(error) => {
                assert_eq!(error.to_string(), "OPENAI_API_KEY is not set");
            }
        }
    }

    #[test]
    fn defaults_select_the_first_provider_and_a_failure_stays_on_that_provider() {
        let scripted = Arc::new(ScriptedProvider::contrasting(Err(ProviderError::Failed(
            "the image service rejected the request".to_string(),
        ))));
        let mut registry = ProviderRegistry::new();
        registry.register(Arc::clone(&scripted) as Arc<dyn ImageProvider>);
        let error = generate_with(
            &registry,
            None,
            None,
            &canvas(false),
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "the image service rejected the request");
        assert_eq!(scripted.calls()[0].model, "scripted-prompt");

        let blocked = Arc::new(
            ScriptedProvider::contrasting(Ok(vec![9])).unavailable("STUDIO_KEY is not set"),
        );
        let mut registry = ProviderRegistry::new();
        registry.register(blocked);
        let error = generate_with(
            &registry,
            None,
            Some("scripted-prompt"),
            &canvas(false),
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "STUDIO_KEY is not set");
        assert!(matches!(error, ProviderError::Unavailable(_)));
    }

    #[test]
    fn a_reference_past_the_model_limit_is_rejected() {
        let model = ModelDescriptor {
            id: "limited".to_string(),
            name: "Limited".to_string(),
            capabilities: ModelCapabilities {
                text_to_image: true,
                image_to_image: true,
                max_reference_images: 0,
            },
        };
        let error = check_request(&model, &canvas(true)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Limited does not accept a reference image"
        );
    }
}
