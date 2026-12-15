//! OpenAI Images API. Native only. The key is read from the environment and
//! is not stored on the request. The WebAssembly build lists the same model
//! and reports that this process cannot call the service.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::{GenerationRequest, ImageProvider, ModelCapabilities, ModelDescriptor, ProviderError};

const MODEL: &str = "gpt-image-2.5-flare";
#[cfg(not(target_arch = "wasm32"))]
const DEFAULT_BASE: &str = "https://api.openai.com/v1";

pub struct OpenAiProvider {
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

impl std::fmt::Debug for OpenAiProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("OpenAiProvider")
    }
}

impl OpenAiProvider {
    /// The built-in provider. A native request reads `OPENAI_API_KEY` when it starts.
    pub fn builtin() -> Self {
        Self {
            models: flare_models(),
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
impl OpenAiProvider {
    /// Reads `OPENAI_API_KEY`. An absent or empty value is unavailable.
    pub fn from_env() -> Result<Self, ProviderError> {
        let key = std::env::var("OPENAI_API_KEY").ok();
        availability_for_key(key.as_deref())?;
        Self::with_endpoint(key.ok_or_else(missing_key)?, DEFAULT_BASE.to_string())
    }

    pub fn with_endpoint(api_key: String, base: String) -> Result<Self, ProviderError> {
        availability_for_key(Some(api_key.as_str()))?;
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(180))
            .user_agent("lascaux")
            .build()
            .map_err(|_| ProviderError::Failed("could not start the image client".to_string()))?;
        Ok(Self {
            models: flare_models(),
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
        use std::sync::atomic::Ordering;

        let (path, body) = request_json(model, request)?;
        let (client, api_key, base) = self.connection()?;
        let url = format!("{}/{}", base.trim_end_matches('/'), path);
        // Cancel is checked around the request. The socket is not aborted, so a
        // request the service has accepted may still be billed.
        let response = client
            .post(url)
            .bearer_auth(&api_key)
            .json(&body)
            .send()
            .map_err(|error| failed(&api_key, &error.to_string()))?;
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
            let message = error_message(&text)
                .unwrap_or_else(|| "the image service rejected the request".to_string());
            return Err(failed(&api_key, &message));
        }
        png_from_images_body(&text)
    }
}

impl ImageProvider for OpenAiProvider {
    fn id(&self) -> &str {
        "openai"
    }

    fn display_name(&self) -> &str {
        "OpenAI"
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
            let key = std::env::var("OPENAI_API_KEY").ok();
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

fn flare_models() -> Vec<ModelDescriptor> {
    vec![ModelDescriptor {
        id: MODEL.to_string(),
        name: "GPT Image 2.5 Flare".to_string(),
        capabilities: ModelCapabilities {
            text_to_image: true,
            image_to_image: true,
            max_reference_images: 1,
        },
    }]
}

#[cfg(not(target_arch = "wasm32"))]
fn missing_key() -> ProviderError {
    ProviderError::Unavailable("OPENAI_API_KEY is not set".to_string())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn availability_for_key(key: Option<&str>) -> Result<(), ProviderError> {
    match key {
        Some(key) if !key.is_empty() => Ok(()),
        _ => Err(missing_key()),
    }
}

#[cfg(target_arch = "wasm32")]
fn browser_blocked() -> ProviderError {
    ProviderError::Unavailable(
        "Image generation runs in the desktop app and the CLI. This browser build does not send the canvas or the prompt to OpenAI.".to_string(),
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

/// OpenAI's error text can include the start and end of a rejected key.
/// That text is not shown.
#[cfg(not(target_arch = "wasm32"))]
fn leaks_credential(text: &str, secret: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("api key") || lower.contains("api_key") {
        return true;
    }
    secret.len() >= 8 && text.contains(&secret[..8])
}

/// Generations for a prompt. Edits when a reference PNG is attached.
///
/// `request` carries the canvas size. The body uses the flare size for that canvas.
#[cfg(not(target_arch = "wasm32"))]
fn request_json(
    model: &str,
    request: &GenerationRequest,
) -> Result<(&'static str, serde_json::Value), ProviderError> {
    use serde_json::json;

    let (width, height) = output_size(request.width, request.height);
    if !flare_size_ok(width, height) {
        return Err(ProviderError::Failed(
            "the requested size is not supported by the image service".to_string(),
        ));
    }
    let size = format!("{width}x{height}");
    let mut body = json!({
        "model": model,
        "prompt": request.prompt,
        "n": 1,
        "size": size,
        "quality": "low",
        "output_format": "png",
    });
    let Some(png) = &request.reference_png else {
        return Ok(("images/generations", body));
    };
    let url = data_url(png)?;
    body["images"] = json!([{ "image_url": url }]);
    Ok(("images/edits", body))
}

#[cfg(not(target_arch = "wasm32"))]
fn data_url(png: &[u8]) -> Result<String, ProviderError> {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    /// `image_url` accepts at most this many characters, including the data-URL prefix.
    const MAX_IMAGE_URL_CHARS: usize = 20_971_520;
    let encoded = STANDARD.encode(png);
    let url = format!("data:image/png;base64,{encoded}");
    if url.chars().count() > MAX_IMAGE_URL_CHARS {
        return Err(ProviderError::Failed(
            "the reference image is too large to send".to_string(),
        ));
    }
    Ok(url)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn png_from_images_body(body: &str) -> Result<Vec<u8>, ProviderError> {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde_json::Value;

    /// Response JSON, including the base64 image, is not read past this many bytes.
    const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
    let value: Value = serde_json::from_str(body).map_err(|_| ProviderError::Malformed)?;
    let Some(b64) = value
        .get("data")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(|item| item.get("b64_json"))
        .and_then(Value::as_str)
    else {
        return Err(ProviderError::Malformed);
    };
    let encoded = b64.trim();
    if encoded.len() / 4 * 3 > MAX_RESPONSE_BYTES {
        return Err(ProviderError::Failed(
            "the image service returned a response that is too large".to_string(),
        ));
    }
    let bytes = STANDARD
        .decode(encoded)
        .map_err(|_| ProviderError::Malformed)?;
    if bytes.is_empty() {
        return Err(ProviderError::Malformed);
    }
    Ok(bytes)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_body(response: reqwest::blocking::Response) -> Result<String, ProviderError> {
    use std::io::Read;

    const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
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
    value
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .map(str::to_string)
}

/// Size to request from `gpt-image-2.5-flare` for a canvas of `width` by `height`.
///
/// The service requires both sides to be multiples of 16, an aspect ratio from
/// 1:3 through 3:1, neither side above 3840, and a pixel count from 655_360
/// through 8_294_400. The canvas aspect is clamped into that ratio. Among the
/// sizes that follow it, this picks the closest aspect, then the area closest
/// to the canvas area after that area is clamped into the same pixel range.
/// A small canvas scales up. A large canvas scales down. The returned image is
/// resampled onto the canvas later, so this size is only the request.
#[cfg(not(target_arch = "wasm32"))]
fn output_size(width: u32, height: u32) -> (u32, u32) {
    let width = u64::from(width.max(1));
    let height = u64::from(height.max(1));
    let (ratio_w, ratio_h) = clamped_ratio(width, height);
    let target_area = width.saturating_mul(height).clamp(MIN_PIXELS, MAX_PIXELS);
    let mut best: Option<SizeChoice> = None;
    let mut edge = 16u64;
    while edge <= MAX_EDGE {
        for long_is_width in [true, false] {
            let (long_ratio, short_ratio) = if long_is_width {
                (ratio_w, ratio_h)
            } else {
                (ratio_h, ratio_w)
            };
            if long_ratio == 0 {
                continue;
            }
            let short = nearest_multiple_of_16(edge * short_ratio / long_ratio);
            let (sized_width, sized_height) = if long_is_width {
                (edge, short)
            } else {
                (short, edge)
            };
            if !flare_size(sized_width, sized_height) {
                continue;
            }
            if (sized_width >= sized_height) != (ratio_w >= ratio_h) && sized_width != sized_height
            {
                continue;
            }
            let aspect_error = (u128::from(sized_width) * u128::from(ratio_h))
                .abs_diff(u128::from(sized_height) * u128::from(ratio_w));
            let area = sized_width * sized_height;
            let choice = SizeChoice {
                width: sized_width,
                height: sized_height,
                aspect_error,
                area_error: area.abs_diff(target_area),
            };
            best = Some(match best {
                Some(current) if !choice.better_than(&current) => current,
                _ => choice,
            });
        }
        edge += 16;
    }
    let best = best.expect("gpt-image-2.5-flare has a legal size");
    (best.width as u32, best.height as u32)
}

#[cfg(not(target_arch = "wasm32"))]
const MIN_PIXELS: u64 = 655_360;
#[cfg(not(target_arch = "wasm32"))]
const MAX_PIXELS: u64 = 8_294_400;
#[cfg(not(target_arch = "wasm32"))]
const MAX_EDGE: u64 = 3840;

#[cfg(not(target_arch = "wasm32"))]
struct SizeChoice {
    width: u64,
    height: u64,
    aspect_error: u128,
    area_error: u64,
}

#[cfg(not(target_arch = "wasm32"))]
impl SizeChoice {
    fn better_than(&self, other: &Self) -> bool {
        (
            self.aspect_error,
            self.area_error,
            self.width * self.height,
            self.width,
        ) < (
            other.aspect_error,
            other.area_error,
            other.width * other.height,
            other.width,
        )
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn clamped_ratio(width: u64, height: u64) -> (u64, u64) {
    if width > height.saturating_mul(3) {
        (height.saturating_mul(3), height)
    } else if height > width.saturating_mul(3) {
        (width, width.saturating_mul(3))
    } else {
        (width, height)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn nearest_multiple_of_16(value: u64) -> u64 {
    (value.saturating_add(8) / 16 * 16).clamp(16, MAX_EDGE)
}

#[cfg(not(target_arch = "wasm32"))]
fn flare_size_ok(width: u32, height: u32) -> bool {
    flare_size(u64::from(width), u64::from(height))
}

#[cfg(not(target_arch = "wasm32"))]
fn flare_size(width: u64, height: u64) -> bool {
    width > 0
        && height > 0
        && width.is_multiple_of(16)
        && height.is_multiple_of(16)
        && width <= MAX_EDGE
        && height <= MAX_EDGE
        && width <= height.saturating_mul(3)
        && height <= width.saturating_mul(3)
        && {
            let area = width.saturating_mul(height);
            (MIN_PIXELS..=MAX_PIXELS).contains(&area)
        }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use lascaux_core::{Document, Rgba, png_bytes};

    use super::*;
    use crate::ImageProvider;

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

    #[test]
    fn a_missing_or_empty_key_is_unavailable_and_a_key_is_not() {
        assert_eq!(
            availability_for_key(None).unwrap_err().to_string(),
            "OPENAI_API_KEY is not set"
        );
        assert_eq!(
            availability_for_key(Some("")).unwrap_err().to_string(),
            "OPENAI_API_KEY is not set"
        );
        assert!(availability_for_key(Some("present")).is_ok());
    }

    #[test]
    fn output_size_matches_flare_limits() {
        assert_eq!(output_size(4, 4), (816, 816));
        assert_eq!(output_size(704, 704), (816, 816));
        assert_eq!(output_size(1024, 1024), (1024, 1024));
        assert_eq!(output_size(4000, 4000), (2880, 2880));
        assert_eq!(output_size(2000, 1000), (1984, 992));
        assert_eq!(output_size(1000, 2000), (992, 1984));
        assert_eq!(output_size(1024, 512), (1152, 576));
        assert_eq!(output_size(100, 3000), (480, 1440));
        assert_eq!(output_size(3000, 100), (1440, 480));
        for (width, height) in [
            (1, 1),
            (4, 4),
            (704, 704),
            (816, 816),
            (1024, 1024),
            (1024, 512),
            (2000, 1000),
            (1000, 2000),
            (100, 3000),
            (3000, 100),
            (4000, 4000),
            (640, 480),
            (8000, 100),
            (100, 8000),
        ] {
            let (sized_width, sized_height) = output_size(width, height);
            assert!(
                flare_size(u64::from(sized_width), u64::from(sized_height)),
                "{width}x{height} -> {sized_width}x{sized_height}"
            );
        }
    }

    #[test]
    fn a_response_body_yields_png_bytes_and_rejects_a_bad_body() {
        let png = tiny_png();
        let body = serde_json::json!({
            "data": [{ "b64_json": STANDARD.encode(&png) }]
        });
        assert_eq!(png_from_images_body(&body.to_string()).unwrap(), png);
        assert_eq!(
            png_from_images_body("{\"error\":{\"message\":\"nope\"}}"),
            Err(ProviderError::Malformed)
        );
        assert_eq!(
            png_from_images_body("{\"data\":[{\"b64_json\":\"@@@@\"}]}"),
            Err(ProviderError::Malformed)
        );
    }

    #[test]
    fn the_request_body_has_no_credential_and_a_reference_uses_edits() {
        let secret = "super-secret-key";
        let prompt = GenerationRequest {
            prompt: "a red circle".to_string(),
            reference_png: None,
            width: 1024,
            height: 1024,
        };
        let (path, body) = request_json(MODEL, &prompt).unwrap();
        assert_eq!(path, "images/generations");
        let text = body.to_string();
        assert!(!text.contains(secret));
        assert_eq!(body["model"], MODEL);
        assert_eq!(body["output_format"], "png");
        assert_eq!(body["size"], "1024x1024");
        assert!(body.get("images").is_none());

        let with_reference = GenerationRequest {
            reference_png: Some(tiny_png()),
            ..prompt
        };
        let (path, body) = request_json(MODEL, &with_reference).unwrap();
        assert_eq!(path, "images/edits");
        let url = body["images"][0]["image_url"].as_str().unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
        assert!(!body.to_string().contains(secret));

        let canvas = GenerationRequest {
            prompt: "a red circle".to_string(),
            reference_png: None,
            width: 4,
            height: 4,
        };
        let (_path, body) = request_json(MODEL, &canvas).unwrap();
        assert_eq!(body["size"], "816x816");
        let odd = GenerationRequest {
            width: 704,
            height: 704,
            ..canvas
        };
        let (_path, body) = request_json(MODEL, &odd).unwrap();
        assert_eq!(body["size"], "816x816");
    }

    #[test]
    fn debug_and_errors_omit_the_key_and_cancel_skips_the_network() {
        let secret = "super-secret-key";
        let provider =
            OpenAiProvider::with_endpoint(secret.to_string(), "http://127.0.0.1:9".into()).unwrap();
        assert!(!format!("{provider:?}").contains(secret));
        let request = GenerationRequest {
            prompt: "a red circle".to_string(),
            reference_png: None,
            width: 1024,
            height: 1024,
        };
        let cancelled = provider
            .generate(MODEL, &request, &AtomicBool::new(true))
            .unwrap_err();
        assert_eq!(cancelled, ProviderError::Cancelled);
        let unknown = provider
            .generate("not-a-model", &request, &AtomicBool::new(false))
            .unwrap_err();
        assert_eq!(
            unknown,
            ProviderError::UnknownModel("not-a-model".to_string())
        );
        let refused = provider
            .generate(MODEL, &request, &AtomicBool::new(false))
            .unwrap_err();
        let text = refused.to_string();
        assert!(!text.contains(secret), "{text}");
        assert!(!matches!(refused, ProviderError::Cancelled));
    }

    #[test]
    fn an_error_payload_keeps_its_message_and_loses_the_key() {
        let secret = "super-secret-key";
        let body = format!(r#"{{"error":{{"message":"rejected {secret}"}}}}"#);
        assert_eq!(
            error_message(&body).as_deref(),
            Some(format!("rejected {secret}").as_str())
        );
        assert_eq!(
            failed(secret, &error_message(&body).unwrap()).to_string(),
            "rejected [redacted]"
        );
        let masked = format!(
            "Incorrect API key provided: {}************************{}.",
            &secret[..8],
            &secret[secret.len() - 4..]
        );
        let hidden = failed(secret, &masked).to_string();
        assert_eq!(hidden, "the image service rejected the credentials");
        assert!(!hidden.contains(&secret[..8]));
        assert!(!hidden.contains(&secret[secret.len() - 4..]));
    }

    #[test]
    fn generations_and_edits_round_trip_on_a_local_server() {
        let secret = "test-key-value";
        let png = tiny_png();
        let (base, requests) = exchange(200, &image_json(&png), None);
        let provider = OpenAiProvider::with_endpoint(secret.to_string(), base).unwrap();
        let request = GenerationRequest {
            prompt: "a red circle".to_string(),
            reference_png: None,
            width: 1024,
            height: 1024,
        };
        let returned = provider
            .generate(MODEL, &request, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(returned, png);
        let recorded = requests
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let (headers, payload) = split_request(&recorded);
        assert!(headers.contains("POST /v1/images/generations"), "{headers}");
        assert!(
            headers
                .to_ascii_lowercase()
                .contains(&format!("authorization: bearer {secret}")),
            "{headers}"
        );
        assert!(payload.contains("gpt-image-2.5-flare"));
        assert!(payload.contains("1024x1024"));
        assert!(!payload.contains(secret));

        let (base, requests) = exchange(200, &image_json(&png), None);
        let provider = OpenAiProvider::with_endpoint(secret.to_string(), base).unwrap();
        let request = GenerationRequest {
            reference_png: Some(png.clone()),
            ..request
        };
        let returned = provider
            .generate(MODEL, &request, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(returned, png);
        let recorded = requests
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let (headers, payload) = split_request(&recorded);
        assert!(headers.contains("POST /v1/images/edits"), "{headers}");
        assert!(payload.contains("data:image/png;base64,"));
        assert!(!payload.contains(secret));
    }

    #[test]
    fn a_live_error_and_an_oversized_body_do_not_return_the_key_or_the_body() {
        let secret = "test-key-value";
        let body = format!(r#"{{"error":{{"message":"Incorrect API key provided: {secret}"}}}}"#);
        let (base, _requests) = exchange(401, &body, None);
        let provider = OpenAiProvider::with_endpoint(secret.to_string(), base).unwrap();
        let request = GenerationRequest {
            prompt: "a red circle".to_string(),
            reference_png: None,
            width: 1024,
            height: 1024,
        };
        let error = provider
            .generate(MODEL, &request, &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        assert_eq!(error, "the image service rejected the credentials");
        assert!(!error.contains(secret));

        let (base, _requests) = exchange(200, "x", Some(40_000_000));
        let provider = OpenAiProvider::with_endpoint(secret.to_string(), base).unwrap();
        let error = provider
            .generate(MODEL, &request, &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        assert!(error.contains("too large"), "{error}");
        assert!(!error.contains(secret));
    }

    fn image_json(png: &[u8]) -> String {
        format!(r#"{{"data":[{{"b64_json":"{}"}}]}}"#, STANDARD.encode(png))
    }

    fn exchange(
        status: u16,
        body: &str,
        content_length: Option<usize>,
    ) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::Duration;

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
            let length = content_length.unwrap_or(body.len());
            let reason = if status == 200 { "OK" } else { "Error" };
            let header = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(body.as_bytes());
        });
        (format!("http://{addr}/v1"), receiver)
    }

    fn split_request(request: &str) -> (&str, &str) {
        request.split_once("\r\n\r\n").unwrap_or((request, ""))
    }
}
