//! Google Gemini image generation through the Interactions API.
//!
//! Native only. The key is read from `GEMINI_API_KEY` and is not stored on the
//! request. The WebAssembly build lists the same models and reports that this
//! process cannot call the service.
//!
//! Model ids, aspect ratios, and the request shape follow the Gemini image
//! generation guide and the Interactions API reference. A request asks for one
//! inline PNG. The returned image is resampled onto the canvas later.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::{GenerationRequest, ImageProvider, ModelCapabilities, ModelDescriptor, ProviderError};

#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

const NANO_BANANA_3: &str = "gemini-nano-banana-3";
const NANO_BANANA_2_1: &str = "gemini-nano-banana-2.1";
const NANO_BANANA_PRO: &str = "gemini-3-pro-image";

#[cfg(not(target_arch = "wasm32"))]
const DEFAULT_BASE: &str = "https://generativelanguage.googleapis.com";
#[cfg(not(target_arch = "wasm32"))]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);

pub struct GeminiProvider {
    models: Vec<ModelDescriptor>,
    #[cfg(not(target_arch = "wasm32"))]
    endpoint: Option<FixedEndpoint>,
}

#[cfg(not(target_arch = "wasm32"))]
struct FixedEndpoint {
    api_key: String,
    base: String,
    client: reqwest::blocking::Client,
}

impl std::fmt::Debug for GeminiProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("GeminiProvider")
    }
}

impl GeminiProvider {
    /// The built-in provider. A native request reads `GEMINI_API_KEY` when it starts.
    pub fn builtin() -> Self {
        Self {
            models: gemini_models(),
            #[cfg(not(target_arch = "wasm32"))]
            endpoint: None,
        }
    }

    fn known_model(&self, model: &str) -> Result<(), ProviderError> {
        if self.models.iter().any(|candidate| candidate.id == model) {
            Ok(())
        } else {
            Err(ProviderError::UnknownModel(model.to_string()))
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl GeminiProvider {
    /// Reads `GEMINI_API_KEY`. An absent or empty value is unavailable.
    pub fn from_env() -> Result<Self, ProviderError> {
        let key = std::env::var("GEMINI_API_KEY").ok();
        availability_for_key(key.as_deref())?;
        Self::with_endpoint(key.ok_or_else(missing_key)?, DEFAULT_BASE.to_string())
    }

    pub fn with_endpoint(api_key: String, base: String) -> Result<Self, ProviderError> {
        Self::with_timeout(api_key, base, REQUEST_TIMEOUT)
    }

    fn with_timeout(
        api_key: String,
        base: String,
        timeout: Duration,
    ) -> Result<Self, ProviderError> {
        availability_for_key(Some(api_key.as_str()))?;
        let client = reqwest::blocking::Client::builder()
            .timeout(timeout)
            .user_agent("lascaux")
            .build()
            .map_err(|_| ProviderError::Failed("could not start the image client".to_string()))?;
        Ok(Self {
            models: gemini_models(),
            endpoint: Some(FixedEndpoint {
                api_key,
                base,
                client,
            }),
        })
    }

    fn connection(&self) -> Result<(reqwest::blocking::Client, String, String), ProviderError> {
        if let Some(endpoint) = &self.endpoint {
            return Ok((
                endpoint.client.clone(),
                endpoint.api_key.clone(),
                endpoint.base.clone(),
            ));
        }
        let provider = Self::from_env()?;
        let endpoint = provider.endpoint.expect("from_env stores an endpoint");
        Ok((endpoint.client, endpoint.api_key, endpoint.base))
    }

    fn generate_native(
        &self,
        model: &str,
        request: &GenerationRequest,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, ProviderError> {
        let body = request_json(model, request)?;
        let (client, api_key, base) = self.connection()?;
        let url = format!("{}/v1beta/interactions", base.trim_end_matches('/'));
        // Cancel is checked around the request. The socket is not aborted, so a
        // request the service has accepted may still be billed.
        let response = client
            .post(url)
            .header("x-goog-api-key", &api_key)
            .json(&body)
            .send()
            .map_err(|error| {
                if error.is_timeout() {
                    ProviderError::Failed("the image service timed out".to_string())
                } else {
                    failed(&api_key, &error.to_string())
                }
            })?;
        if cancel.load(Ordering::Relaxed) {
            return Err(ProviderError::Cancelled);
        }
        let status = response.status();
        let text = read_body(response).map_err(|error| match error {
            ProviderError::Failed(message) => failed(&api_key, &message),
            other => other,
        })?;
        if cancel.load(Ordering::Relaxed) {
            return Err(ProviderError::Cancelled);
        }
        if !status.is_success() {
            return Err(failure_from_http(status.as_u16(), &text, &api_key));
        }
        if content_filtered(&text) {
            return Err(ProviderError::Failed(
                "the image service blocked this request".to_string(),
            ));
        }
        if interaction_failed(&text) {
            let message = error_message(&text)
                .unwrap_or_else(|| "the image service rejected the request".to_string());
            return Err(failed(&api_key, &message));
        }
        png_from_interaction(&text)
    }
}

impl ImageProvider for GeminiProvider {
    fn id(&self) -> &str {
        "gemini"
    }

    fn display_name(&self) -> &str {
        "Gemini"
    }

    fn models(&self) -> &[ModelDescriptor] {
        &self.models
    }

    fn availability(&self) -> Result<(), ProviderError> {
        #[cfg(target_arch = "wasm32")]
        {
            return Err(browser_blocked());
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.endpoint.is_some() {
                return Ok(());
            }
            let key = std::env::var("GEMINI_API_KEY").ok();
            availability_for_key(key.as_deref())
        }
    }

    fn generate(
        &self,
        model: &str,
        request: &GenerationRequest,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, ProviderError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(ProviderError::Cancelled);
        }
        self.known_model(model)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = request;
            Err(browser_blocked())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.generate_native(model, request, cancel)
        }
    }
}

fn gemini_models() -> Vec<ModelDescriptor> {
    let capabilities = ModelCapabilities {
        text_to_image: true,
        image_to_image: true,
        max_reference_images: 1,
    };
    vec![
        ModelDescriptor {
            id: NANO_BANANA_3.to_string(),
            name: "Nano Banana 3".to_string(),
            capabilities,
        },
        ModelDescriptor {
            id: NANO_BANANA_2_1.to_string(),
            name: "Nano Banana 2.1".to_string(),
            capabilities,
        },
        ModelDescriptor {
            id: NANO_BANANA_PRO.to_string(),
            name: "Nano Banana Pro".to_string(),
            capabilities,
        },
    ]
}

#[cfg(not(target_arch = "wasm32"))]
fn missing_key() -> ProviderError {
    ProviderError::Unavailable("GEMINI_API_KEY is not set".to_string())
}

#[cfg(not(target_arch = "wasm32"))]
fn availability_for_key(key: Option<&str>) -> Result<(), ProviderError> {
    match key {
        Some(key) if !key.is_empty() => Ok(()),
        _ => Err(missing_key()),
    }
}

#[cfg(target_arch = "wasm32")]
fn browser_blocked() -> ProviderError {
    ProviderError::Unavailable(
        "Image generation runs in the desktop app and the CLI. This browser build does not send the canvas or the prompt to Gemini.".to_string(),
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn failed(secret: &str, message: &str) -> ProviderError {
    let scrubbed = crate::redact(message, secret);
    if leaks_credential(&scrubbed, secret) {
        return ProviderError::Failed("the image service rejected the credentials".to_string());
    }
    ProviderError::Failed(scrubbed)
}

#[cfg(not(target_arch = "wasm32"))]
fn leaks_credential(text: &str, secret: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("api key") || lower.contains("api_key") {
        return true;
    }
    secret.len() >= 8 && text.contains(&secret[..8])
}

#[cfg(not(target_arch = "wasm32"))]
fn failure_from_http(status: u16, body: &str, secret: &str) -> ProviderError {
    if content_filtered(body) {
        return ProviderError::Failed("the image service blocked this request".to_string());
    }
    if status == 429 {
        let message = error_message(body)
            .unwrap_or_else(|| "the image service rate-limited the request".to_string());
        return failed(secret, &message);
    }
    let message =
        error_message(body).unwrap_or_else(|| "the image service rejected the request".to_string());
    failed(secret, &message)
}

#[cfg(not(target_arch = "wasm32"))]
fn content_filtered(body: &str) -> bool {
    use serde_json::Value;

    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    if value
        .pointer("/error/status")
        .and_then(Value::as_str)
        .is_some_and(safety_status)
    {
        return true;
    }
    if value.pointer("/promptFeedback/blockReason").is_some()
        || value.pointer("/prompt_feedback/block_reason").is_some()
    {
        return true;
    }
    error_message(body).is_some_and(|message| message_is_filter(&message))
}

#[cfg(not(target_arch = "wasm32"))]
fn safety_status(status: &str) -> bool {
    matches!(
        status.to_ascii_uppercase().as_str(),
        "SAFETY" | "BLOCKED" | "PROHIBITED_CONTENT" | "IMAGE_SAFETY"
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn message_is_filter(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("safety")
        || lower.contains("prohibited")
        || lower.contains("content filter")
        || lower.contains("blocked")
}

#[cfg(not(target_arch = "wasm32"))]
fn interaction_failed(body: &str) -> bool {
    use serde_json::Value;

    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    value
        .get("status")
        .and_then(Value::as_str)
        .is_some_and(|status| status.eq_ignore_ascii_case("failed"))
}

/// One Interactions API call. A reference PNG is an image block beside the prompt.
///
/// `aspect_ratio` and `image_size` are the closest Gemini output for the canvas.
/// The service returns that tier; the editor resamples it onto the canvas.
#[cfg(not(target_arch = "wasm32"))]
fn request_json(
    model: &str,
    request: &GenerationRequest,
) -> Result<serde_json::Value, ProviderError> {
    use serde_json::json;

    let (aspect_ratio, image_size) = output_format(model, request.width, request.height);
    let response_format = json!({
        "type": "image",
        "mime_type": "image/png",
        "aspect_ratio": aspect_ratio,
        "image_size": image_size,
        "delivery": "inline",
    });
    let input = match &request.reference_png {
        None => json!(request.prompt),
        Some(png) => json!([
            { "type": "text", "text": request.prompt },
            { "type": "image", "mime_type": "image/png", "data": image_base64(png)? },
        ]),
    };
    Ok(json!({
        "model": model,
        "input": input,
        "store": false,
        "response_format": response_format,
    }))
}

#[cfg(not(target_arch = "wasm32"))]
fn image_base64(png: &[u8]) -> Result<String, ProviderError> {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    /// Inline image bytes, before base64, that one request will carry.
    const MAX_REFERENCE_BYTES: usize = 20 * 1024 * 1024;
    if png.len() > MAX_REFERENCE_BYTES {
        return Err(ProviderError::Failed(
            "the reference image is too large to send".to_string(),
        ));
    }
    Ok(STANDARD.encode(png))
}

/// Aspect ratio and resolution tier for `model` and a canvas of `width` by `height`.
///
/// Nano Banana 3 and 2.1 accept the extended ratios `1:4`, `4:1`, `1:8`, and
/// `8:1`. Nano Banana Pro does not. Every model is asked for `1K`, `2K`, or
/// `4K`. Nano Banana 3 can return `8K`, and an 8192×8192 PNG is 67_108_864
/// pixels, past the decoder limit of 64_000_000, so that tier is not requested.
/// The chosen tier is the one whose pixel area is closest to the canvas. An
/// equal distance keeps the smaller tier.
#[cfg(not(target_arch = "wasm32"))]
fn output_format(model: &str, width: u32, height: u32) -> (&'static str, &'static str) {
    let width = width.max(1);
    let height = height.max(1);
    let extended = matches!(model, NANO_BANANA_3 | NANO_BANANA_2_1);
    let ratio = RATIOS
        .iter()
        .filter(|ratio| extended || !ratio.extended)
        .min_by(|left, right| {
            let left_error = aspect_error(width, height, left.width, left.height);
            let right_error = aspect_error(width, height, right.width, right.height);
            let left_scaled = left_error.saturating_mul(u128::from(right.height));
            let right_scaled = right_error.saturating_mul(u128::from(left.height));
            left_scaled.cmp(&right_scaled)
        })
        .expect("gemini has an aspect ratio");
    let target = u64::from(width).saturating_mul(u64::from(height));
    let image_size = RESOLUTION_TIERS
        .iter()
        .min_by_key(|(_, scale)| {
            let scale = u64::from(*scale);
            let area = u64::from(ratio.width)
                .saturating_mul(scale)
                .saturating_mul(u64::from(ratio.height))
                .saturating_mul(scale);
            area.abs_diff(target)
        })
        .expect("gemini has a resolution tier")
        .0;
    (ratio.label, image_size)
}

#[cfg(not(target_arch = "wasm32"))]
fn aspect_error(width: u32, height: u32, ratio_w: u32, ratio_h: u32) -> u128 {
    let width = u128::from(width);
    let height = u128::from(height);
    let ratio_w = u128::from(ratio_w);
    let ratio_h = u128::from(ratio_h);
    width
        .saturating_mul(ratio_h)
        .abs_diff(height.saturating_mul(ratio_w))
}

/// `1K`, `2K`, and `4K`. `8K` is omitted: its square is larger than a document.
#[cfg(not(target_arch = "wasm32"))]
const RESOLUTION_TIERS: &[(&str, u32)] = &[("1K", 1), ("2K", 2), ("4K", 4)];

/// Decoded PNG bytes for a 4096×4096 RGBA image, including one filter byte per
/// row and a chunk allowance. That is the largest 4K tier.
#[cfg(not(target_arch = "wasm32"))]
const MAX_DECODED_PNG_BYTES: usize = 4096 * (4096 * 4 + 1) + 64 * 1024;

/// Base64 expansion of [`MAX_DECODED_PNG_BYTES`], plus the interaction JSON
/// around the image. The HTTP reader stops at this many bytes.
#[cfg(not(target_arch = "wasm32"))]
const RESPONSE_JSON_OVERHEAD: usize = 1024 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const MAX_RESPONSE_BYTES: usize = MAX_DECODED_PNG_BYTES.div_ceil(3) * 4 + RESPONSE_JSON_OVERHEAD;

#[cfg(not(target_arch = "wasm32"))]
const _: () = {
    assert!(MAX_DECODED_PNG_BYTES >= 4096 * (4096 * 4 + 1));
    assert!(MAX_DECODED_PNG_BYTES > 32 * 1024 * 1024);
    assert!(MAX_RESPONSE_BYTES == MAX_DECODED_PNG_BYTES.div_ceil(3) * 4 + RESPONSE_JSON_OVERHEAD);
    assert!(MAX_RESPONSE_BYTES > MAX_DECODED_PNG_BYTES);
};

/// 1K pixel size for each Interactions API aspect ratio, from the Nano Banana 3 table.
#[cfg(not(target_arch = "wasm32"))]
struct AspectRatio {
    label: &'static str,
    width: u32,
    height: u32,
    /// `1:4`, `4:1`, `1:8`, and `8:1` are not accepted by Nano Banana Pro.
    extended: bool,
}

#[cfg(not(target_arch = "wasm32"))]
const RATIOS: &[AspectRatio] = &[
    AspectRatio {
        label: "1:1",
        width: 1024,
        height: 1024,
        extended: false,
    },
    AspectRatio {
        label: "2:3",
        width: 832,
        height: 1248,
        extended: false,
    },
    AspectRatio {
        label: "3:2",
        width: 1248,
        height: 832,
        extended: false,
    },
    AspectRatio {
        label: "3:4",
        width: 864,
        height: 1152,
        extended: false,
    },
    AspectRatio {
        label: "4:3",
        width: 1152,
        height: 864,
        extended: false,
    },
    AspectRatio {
        label: "4:5",
        width: 895,
        height: 1120,
        extended: false,
    },
    AspectRatio {
        label: "5:4",
        width: 1120,
        height: 895,
        extended: false,
    },
    AspectRatio {
        label: "9:16",
        width: 756,
        height: 1344,
        extended: false,
    },
    AspectRatio {
        label: "16:9",
        width: 1344,
        height: 756,
        extended: false,
    },
    AspectRatio {
        label: "21:9",
        width: 1493,
        height: 640,
        extended: false,
    },
    AspectRatio {
        label: "1:4",
        width: 512,
        height: 2048,
        extended: true,
    },
    AspectRatio {
        label: "4:1",
        width: 2048,
        height: 512,
        extended: true,
    },
    AspectRatio {
        label: "1:8",
        width: 352,
        height: 2816,
        extended: true,
    },
    AspectRatio {
        label: "8:1",
        width: 2816,
        height: 352,
        extended: true,
    },
];

#[cfg(not(target_arch = "wasm32"))]
fn png_from_interaction(body: &str) -> Result<Vec<u8>, ProviderError> {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde_json::Value;

    let value: Value = serde_json::from_str(body).map_err(|_| ProviderError::Malformed)?;
    let mut encoded = None;
    let mut mime = None;
    let Some(steps) = value.get("steps").and_then(Value::as_array) else {
        return Err(ProviderError::Malformed);
    };
    for step in steps {
        if step.get("type").and_then(Value::as_str) != Some("model_output") {
            continue;
        }
        let Some(content) = step.get("content").and_then(Value::as_array) else {
            continue;
        };
        for block in content {
            if block.get("type").and_then(Value::as_str) != Some("image") {
                continue;
            }
            let Some(data) = block.get("data").and_then(Value::as_str) else {
                continue;
            };
            encoded = Some(data.to_string());
            mime = block
                .get("mime_type")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
    }
    let Some(encoded) = encoded else {
        return Err(ProviderError::Malformed);
    };
    if mime
        .as_deref()
        .is_some_and(|mime| !mime.eq_ignore_ascii_case("image/png"))
    {
        return Err(ProviderError::Malformed);
    }
    let encoded = encoded.trim();
    let encoded = encoded
        .strip_prefix("data:image/png;base64,")
        .unwrap_or(encoded);
    if encoded_png_too_large(encoded.len()) {
        return Err(ProviderError::Failed(
            "the image service returned a response that is too large".to_string(),
        ));
    }
    let bytes = STANDARD
        .decode(encoded)
        .map_err(|_| ProviderError::Malformed)?;
    if bytes.len() > MAX_DECODED_PNG_BYTES {
        return Err(ProviderError::Failed(
            "the image service returned a response that is too large".to_string(),
        ));
    }
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(ProviderError::Malformed);
    }
    Ok(bytes)
}

/// `true` when base64 text cannot decode into [`MAX_DECODED_PNG_BYTES`].
#[cfg(not(target_arch = "wasm32"))]
fn encoded_png_too_large(encoded_len: usize) -> bool {
    encoded_len > MAX_DECODED_PNG_BYTES.div_ceil(3) * 4
}

#[cfg(not(target_arch = "wasm32"))]
fn read_body(response: reqwest::blocking::Response) -> Result<String, ProviderError> {
    use std::io::Read;

    if response
        .content_length()
        .is_some_and(|len| len > MAX_RESPONSE_BYTES as u64)
    {
        return Err(ProviderError::Failed(
            "the image service returned a response that is too large".to_string(),
        ));
    }
    let mut body = Vec::new();
    response
        .take(MAX_RESPONSE_BYTES as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|error| ProviderError::Failed(error.to_string()))?;
    if body.len() > MAX_RESPONSE_BYTES {
        return Err(ProviderError::Failed(
            "the image service returned a response that is too large".to_string(),
        ));
    }
    String::from_utf8(body).map_err(|_| ProviderError::Malformed)
}

#[cfg(not(target_arch = "wasm32"))]
fn error_message(body: &str) -> Option<String> {
    use serde_json::Value;

    let value: Value = serde_json::from_str(body).ok()?;
    if let Some(message) = value
        .pointer("/error/message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|message| !message.is_empty())
    {
        return Some(message.to_string());
    }
    value
        .get("errors")
        .and_then(Value::as_array)
        .and_then(|errors| errors.first())
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use lascaux_core::{Document, Rgba, png_bytes};

    use super::*;
    use crate::{ImageProvider, ProviderRegistry};

    fn tiny_png() -> Vec<u8> {
        let mut document = Document::new(1, 1).unwrap();
        let id = document.layer_ids().next().unwrap();
        document
            .set_pixel(
                id,
                0,
                0,
                Rgba {
                    r: 1,
                    g: 2,
                    b: 3,
                    a: 255,
                },
            )
            .unwrap();
        png_bytes(&document).unwrap()
    }

    fn prompt(width: u32, height: u32, reference: bool) -> GenerationRequest {
        GenerationRequest {
            prompt: "a red circle".to_string(),
            reference_png: reference.then(tiny_png),
            width,
            height,
        }
    }

    #[test]
    fn builtin_lists_gemini_after_openai_and_a_missing_key_is_unavailable() {
        let listed = ProviderRegistry::builtin().list();
        assert_eq!(listed[0].id, "openai");
        let gemini = listed
            .iter()
            .find(|provider| provider.id == "gemini")
            .unwrap();
        assert_eq!(gemini.name, "Gemini");
        assert_eq!(
            gemini
                .models
                .iter()
                .map(|model| (model.id.as_str(), model.name.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (NANO_BANANA_3, "Nano Banana 3"),
                (NANO_BANANA_2_1, "Nano Banana 2.1"),
                (NANO_BANANA_PRO, "Nano Banana Pro"),
            ]
        );
        for model in &gemini.models {
            assert!(model.capabilities.text_to_image);
            assert!(model.capabilities.image_to_image);
            assert_eq!(model.capabilities.max_reference_images, 1);
        }
        assert_eq!(
            availability_for_key(None).unwrap_err().to_string(),
            "GEMINI_API_KEY is not set"
        );
        assert_eq!(
            availability_for_key(Some("")).unwrap_err().to_string(),
            "GEMINI_API_KEY is not set"
        );
        assert!(availability_for_key(Some("present")).is_ok());
        match ProviderRegistry::builtin().prepare(None, None, &prompt(64, 64, false)) {
            Ok(prepared) => assert_eq!(prepared.provider.id(), "openai"),
            Err(error) => assert_eq!(error.to_string(), "OPENAI_API_KEY is not set"),
        }
    }

    #[test]
    fn output_format_picks_the_closest_aspect_and_tier() {
        assert_eq!(output_format(NANO_BANANA_3, 1024, 1024), ("1:1", "1K"));
        assert_eq!(output_format(NANO_BANANA_3, 4, 4), ("1:1", "1K"));
        assert_eq!(output_format(NANO_BANANA_3, 2000, 1000), ("16:9", "1K"));
        assert_eq!(output_format(NANO_BANANA_3, 1000, 2000), ("9:16", "1K"));
        assert_eq!(output_format(NANO_BANANA_3, 4096, 4096), ("1:1", "4K"));
        assert_eq!(output_format(NANO_BANANA_3, 8000, 8000), ("1:1", "4K"));
        assert_eq!(output_format(NANO_BANANA_2_1, 8000, 8000), ("1:1", "4K"));
        assert_eq!(output_format(NANO_BANANA_PRO, 8000, 8000), ("1:1", "4K"));
        assert_eq!(output_format(NANO_BANANA_3, 8000, 1000), ("8:1", "2K"));
        assert_eq!(output_format(NANO_BANANA_2_1, 8000, 1000), ("8:1", "2K"));
        assert_eq!(output_format(NANO_BANANA_PRO, 8000, 1000), ("21:9", "2K"));
        assert_eq!(output_format(NANO_BANANA_3, 100, 3000), ("1:8", "1K"));
        assert_eq!(output_format(NANO_BANANA_PRO, 100, 3000), ("9:16", "1K"));
        assert_eq!(output_format(NANO_BANANA_3, 1800, 1800), ("1:1", "2K"));
    }

    #[test]
    fn the_request_body_asks_for_a_png_and_a_reference_is_an_image_block() {
        let secret = "gemini-secret-key";
        let body = request_json(NANO_BANANA_3, &prompt(1024, 1024, false)).unwrap();
        let text = body.to_string();
        assert!(!text.contains(secret));
        assert_eq!(body["model"], NANO_BANANA_3);
        assert_eq!(body["input"], "a red circle");
        assert_eq!(body["store"], false);
        assert_eq!(body["response_format"]["type"], "image");
        assert_eq!(body["response_format"]["mime_type"], "image/png");
        assert_eq!(body["response_format"]["aspect_ratio"], "1:1");
        assert_eq!(body["response_format"]["image_size"], "1K");
        assert_eq!(body["response_format"]["delivery"], "inline");

        let wide = request_json(NANO_BANANA_2_1, &prompt(8000, 1000, false)).unwrap();
        assert_eq!(wide["response_format"]["aspect_ratio"], "8:1");
        assert_eq!(wide["response_format"]["image_size"], "2K");
        let pro = request_json(NANO_BANANA_PRO, &prompt(8000, 8000, false)).unwrap();
        assert_eq!(pro["response_format"]["image_size"], "4K");

        let png = tiny_png();
        let with_reference = request_json(NANO_BANANA_3, &prompt(1024, 512, true)).unwrap();
        assert_eq!(with_reference["input"][0]["type"], "text");
        assert_eq!(with_reference["input"][0]["text"], "a red circle");
        assert_eq!(with_reference["input"][1]["type"], "image");
        assert_eq!(with_reference["input"][1]["mime_type"], "image/png");
        assert_eq!(with_reference["input"][1]["data"], STANDARD.encode(&png));
        assert!(!with_reference.to_string().contains(secret));
        assert_eq!(with_reference["response_format"]["aspect_ratio"], "16:9");
    }

    #[test]
    fn a_response_decodes_the_last_png_and_rejects_text_or_a_bad_body() {
        let png = tiny_png();
        let body = interaction_json(&png, "image/png");
        assert_eq!(png_from_interaction(&body).unwrap(), png);

        let text_only = r#"{"status":"completed","steps":[{"type":"model_output","content":[{"type":"text","text":"no image"}]}]}"#;
        assert_eq!(
            png_from_interaction(text_only),
            Err(ProviderError::Malformed)
        );
        assert_eq!(
            png_from_interaction("not-json"),
            Err(ProviderError::Malformed)
        );
        let bad = r#"{"steps":[{"type":"model_output","content":[{"type":"image","mime_type":"image/png","data":"@@@@"}]}]}"#;
        assert_eq!(png_from_interaction(bad), Err(ProviderError::Malformed));
        let jpeg = interaction_json(&png, "image/jpeg");
        assert_eq!(png_from_interaction(&jpeg), Err(ProviderError::Malformed));
        let not_png = r#"{"steps":[{"type":"model_output","content":[{"type":"image","mime_type":"image/png","data":"aGVsbG8="}]}]}"#;
        assert_eq!(png_from_interaction(not_png), Err(ProviderError::Malformed));

        let encoded = STANDARD.encode(&png);
        let thought_only = format!(
            r#"{{"steps":[{{"type":"thought","content":[{{"type":"image","mime_type":"image/png","data":"{encoded}"}}]}}]}}"#
        );
        assert_eq!(
            png_from_interaction(&thought_only),
            Err(ProviderError::Malformed)
        );
        let mut other = Document::new(1, 1).unwrap();
        let id = other.layer_ids().next().unwrap();
        other
            .set_pixel(
                id,
                0,
                0,
                Rgba {
                    r: 9,
                    g: 9,
                    b: 9,
                    a: 255,
                },
            )
            .unwrap();
        let other = png_bytes(&other).unwrap();
        let both = format!(
            r#"{{"steps":[{{"type":"thought","content":[{{"type":"image","mime_type":"image/png","data":"{}"}}]}},{{"type":"model_output","content":[{{"type":"text","text":"done"}},{{"type":"image","mime_type":"image/png","data":"{encoded}"}}]}}]}}"#,
            STANDARD.encode(&other)
        );
        assert_eq!(png_from_interaction(&both).unwrap(), png);
        assert_ne!(other, png);
    }

    #[test]
    fn the_response_budget_accepts_a_max_sized_png_and_rejects_the_next_byte() {
        let encoded_limit = MAX_DECODED_PNG_BYTES.div_ceil(3) * 4;
        assert!(!encoded_png_too_large(encoded_limit));
        assert!(encoded_png_too_large(encoded_limit + 1));
    }

    #[test]
    fn debug_and_errors_omit_the_key_and_cancel_skips_the_network() {
        let secret = "gemini-secret-key";
        let provider =
            GeminiProvider::with_endpoint(secret.to_string(), "http://127.0.0.1:9".into()).unwrap();
        assert!(!format!("{provider:?}").contains(secret));
        let cancelled = provider
            .generate(
                NANO_BANANA_3,
                &prompt(1024, 1024, false),
                &AtomicBool::new(true),
            )
            .unwrap_err();
        assert_eq!(cancelled, ProviderError::Cancelled);
        let unknown = provider
            .generate(
                "not-a-model",
                &prompt(1024, 1024, false),
                &AtomicBool::new(false),
            )
            .unwrap_err();
        assert_eq!(
            unknown,
            ProviderError::UnknownModel("not-a-model".to_string())
        );
        let refused = provider
            .generate(
                NANO_BANANA_3,
                &prompt(1024, 1024, false),
                &AtomicBool::new(false),
            )
            .unwrap_err();
        let text = refused.to_string();
        assert!(!text.contains(secret), "{text}");
        assert!(!matches!(refused, ProviderError::Cancelled));
    }

    #[test]
    fn an_error_payload_keeps_its_message_and_loses_the_key() {
        let secret = "gemini-secret-key";
        let body = format!(r#"{{"error":{{"message":"rejected {secret}"}}}}"#);
        assert_eq!(
            failed(secret, &error_message(&body).unwrap()).to_string(),
            "rejected [redacted]"
        );
        let masked = format!(
            "API key not valid: {}************************{}.",
            &secret[..8],
            &secret[secret.len() - 4..]
        );
        let hidden = failed(secret, &masked).to_string();
        assert_eq!(hidden, "the image service rejected the credentials");
        assert!(!hidden.contains(&secret[..8]));
        assert!(content_filtered(
            r#"{"error":{"status":"SAFETY","message":"blocked"}}"#
        ));
        assert!(content_filtered(
            r#"{"status":"failed","errors":[{"message":"The prompt was blocked due to SAFETY"}]}"#
        ));
    }

    #[test]
    fn generations_and_edits_round_trip_on_a_local_server() {
        let secret = "gemini-secret-key";
        let png = tiny_png();
        let (base, requests) =
            exchange(200, &interaction_json(&png, "image/png"), None, None, None);
        let provider = GeminiProvider::with_endpoint(secret.to_string(), base).unwrap();
        let returned = provider
            .generate(
                NANO_BANANA_3,
                &prompt(1024, 1024, false),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(returned, png);
        let recorded = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        let (headers, payload) = split_request(&recorded);
        assert!(headers.contains("POST /v1beta/interactions"), "{headers}");
        assert!(
            headers
                .to_ascii_lowercase()
                .contains(&format!("x-goog-api-key: {secret}")),
            "{headers}"
        );
        assert!(!payload.contains(secret));
        let body: serde_json::Value = serde_json::from_str(payload).unwrap();
        assert_eq!(body["model"], NANO_BANANA_3);
        assert_eq!(body["input"], "a red circle");
        assert_eq!(body["response_format"]["aspect_ratio"], "1:1");
        assert_eq!(body["response_format"]["image_size"], "1K");
        assert_eq!(body["response_format"]["mime_type"], "image/png");

        let (base, requests) =
            exchange(200, &interaction_json(&png, "image/png"), None, None, None);
        let provider = GeminiProvider::with_endpoint(secret.to_string(), base).unwrap();
        let returned = provider
            .generate(
                NANO_BANANA_2_1,
                &prompt(2000, 1000, true),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(returned, png);
        let recorded = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        let (_headers, payload) = split_request(&recorded);
        assert!(!payload.contains(secret));
        let body: serde_json::Value = serde_json::from_str(payload).unwrap();
        assert_eq!(body["model"], NANO_BANANA_2_1);
        assert_eq!(body["input"][1]["mime_type"], "image/png");
        assert_eq!(body["input"][1]["data"], STANDARD.encode(&png));
        assert_eq!(body["response_format"]["aspect_ratio"], "16:9");
    }

    #[test]
    fn filter_auth_rate_limit_and_malformed_responses_hide_the_key() {
        let secret = "gemini-secret-key";
        let request = prompt(1024, 1024, false);

        let blocked = r#"{"error":{"code":400,"message":"The prompt was blocked due to SAFETY","status":"SAFETY"}}"#;
        let (base, _requests) = exchange(400, blocked, None, None, None);
        let provider = GeminiProvider::with_endpoint(secret.to_string(), base).unwrap();
        let error = provider
            .generate(NANO_BANANA_3, &request, &AtomicBool::new(false))
            .unwrap_err();
        assert_eq!(error.to_string(), "the image service blocked this request");
        assert!(!error.to_string().contains(secret));

        let text_only = r#"{"status":"completed","steps":[{"type":"model_output","content":[{"type":"text","text":"I will not draw that"}]}]}"#;
        let (base, _requests) = exchange(200, text_only, None, None, None);
        let provider = GeminiProvider::with_endpoint(secret.to_string(), base).unwrap();
        let error = provider
            .generate(NANO_BANANA_3, &request, &AtomicBool::new(false))
            .unwrap_err();
        assert_eq!(error, ProviderError::Malformed);

        let auth = format!(
            r#"{{"error":{{"code":401,"message":"API key not valid: {secret}","status":"UNAUTHENTICATED"}}}}"#
        );
        let (base, _requests) = exchange(401, &auth, None, None, None);
        let provider = GeminiProvider::with_endpoint(secret.to_string(), base).unwrap();
        let error = provider
            .generate(NANO_BANANA_3, &request, &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        assert_eq!(error, "the image service rejected the credentials");
        assert!(!error.contains(secret));

        let limited = r#"{"error":{"code":429,"message":"Resource has been exhausted (e.g. check quota).","status":"RESOURCE_EXHAUSTED"}}"#;
        let (base, _requests) = exchange(429, limited, None, None, None);
        let provider = GeminiProvider::with_endpoint(secret.to_string(), base).unwrap();
        let error = provider
            .generate(NANO_BANANA_PRO, &request, &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        assert!(error.contains("exhausted"), "{error}");
        assert!(!error.contains(secret));

        let (base, _requests) = exchange(200, "x", Some(MAX_RESPONSE_BYTES + 1), None, None);
        let provider = GeminiProvider::with_endpoint(secret.to_string(), base).unwrap();
        let error = provider
            .generate(NANO_BANANA_3, &request, &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        assert!(error.contains("too large"), "{error}");
        assert!(!error.contains(secret));
    }

    #[test]
    fn a_slow_server_times_out_and_a_cancel_after_the_response_discards_it() {
        let secret = "gemini-secret-key";
        let (base, _requests) = exchange(200, "late", None, Some(Duration::from_secs(2)), None);
        let provider =
            GeminiProvider::with_timeout(secret.to_string(), base, Duration::from_millis(200))
                .unwrap();
        let error = provider
            .generate(
                NANO_BANANA_3,
                &prompt(64, 64, false),
                &AtomicBool::new(false),
            )
            .unwrap_err()
            .to_string();
        assert_eq!(error, "the image service timed out");
        assert!(!error.contains(secret));

        let png = tiny_png();
        let cancel = Arc::new(AtomicBool::new(false));
        let (base, requests) = exchange(
            200,
            &interaction_json(&png, "image/png"),
            None,
            None,
            Some(Arc::clone(&cancel)),
        );
        let provider = GeminiProvider::with_endpoint(secret.to_string(), base).unwrap();
        let error = provider
            .generate(NANO_BANANA_3, &prompt(32, 32, false), &cancel)
            .unwrap_err();
        assert_eq!(error, ProviderError::Cancelled);
        let _ = requests.recv_timeout(Duration::from_secs(5));
    }

    fn interaction_json(png: &[u8], mime: &str) -> String {
        format!(
            r#"{{"status":"completed","steps":[{{"type":"model_output","content":[{{"type":"text","text":"done"}},{{"type":"image","mime_type":"{mime}","data":"{}"}}]}}]}}"#,
            STANDARD.encode(png)
        )
    }

    /// `cancel_on_request` is set once the request bytes have arrived, before the
    /// response is written, so the provider's post-response check can see it.
    fn exchange(
        status: u16,
        body: &str,
        content_length: Option<usize>,
        delay: Option<Duration>,
        cancel_on_request: Option<Arc<AtomicBool>>,
    ) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let (sender, receiver) = std::sync::mpsc::channel();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = body.to_string();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut request = Vec::new();
            let mut chunk = [0u8; 8192];
            let mut header_end = None;
            let mut length = None;
            loop {
                let read = match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(_) => break,
                };
                request.extend_from_slice(&chunk[..read]);
                if header_end.is_none()
                    && let Some(position) =
                        request.windows(4).position(|window| window == b"\r\n\r\n")
                {
                    header_end = Some(position + 4);
                    let headers = String::from_utf8_lossy(&request[..position]);
                    for line in headers.lines() {
                        let Some(value) = line.split_once(':') else {
                            continue;
                        };
                        if value.0.eq_ignore_ascii_case("content-length") {
                            length = value.1.trim().parse::<usize>().ok();
                        }
                    }
                }
                if let (Some(end), Some(length)) = (header_end, length)
                    && request.len() >= end + length
                {
                    break;
                }
            }
            let _ = sender.send(String::from_utf8_lossy(&request).into_owned());
            if let Some(flag) = cancel_on_request {
                flag.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            if let Some(delay) = delay {
                std::thread::sleep(delay);
            }
            let length = content_length.unwrap_or(body.len());
            let reason = if status == 200 { "OK" } else { "Error" };
            let header = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(body.as_bytes());
        });
        (format!("http://{addr}"), receiver)
    }

    fn split_request(request: &str) -> (&str, &str) {
        request.split_once("\r\n\r\n").unwrap_or((request, ""))
    }
}
