//! OpenAI Images API. Native only. The key is read from the environment and
//! is not stored on the request.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use crate::{GenerationRequest, ImageProvider, ProviderError, redact};

const MODEL: &str = "gpt-image-2.5-flare";
const DEFAULT_BASE: &str = "https://api.openai.com/v1";
/// `image_url` accepts at most this many characters, including the data-URL prefix.
const MAX_IMAGE_URL_CHARS: usize = 20_971_520;

pub struct OpenAiProvider {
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
    /// True when `OPENAI_API_KEY` is set to a non-empty value.
    /// The value is not returned.
    pub fn credentials_available() -> bool {
        std::env::var("OPENAI_API_KEY").is_ok_and(|key| !key.is_empty())
    }

    /// Reads `OPENAI_API_KEY`. An absent or empty value is [`ProviderError::Unavailable`].
    pub fn from_env() -> Result<Self, ProviderError> {
        let key = std::env::var("OPENAI_API_KEY").map_err(|_| ProviderError::Unavailable)?;
        if key.is_empty() {
            return Err(ProviderError::Unavailable);
        }
        Self::with_endpoint(key, DEFAULT_BASE.to_string())
    }

    pub fn with_endpoint(api_key: String, base: String) -> Result<Self, ProviderError> {
        if api_key.is_empty() {
            return Err(ProviderError::Unavailable);
        }
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(180))
            .user_agent("lascaux")
            .build()
            .map_err(|_| ProviderError::Failed("could not start the image client".to_string()))?;
        Ok(Self {
            api_key,
            base,
            client,
        })
    }
}

impl ImageProvider for OpenAiProvider {
    fn generate(
        &self,
        request: &GenerationRequest,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, ProviderError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(ProviderError::Cancelled);
        }
        let (path, body) = request_json(request)?;
        let url = format!("{}/{}", self.base.trim_end_matches('/'), path);
        let response = self
            .client
            .post(url)
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .map_err(|error| failed(&self.api_key, &error.to_string()))?;
        if cancel.load(Ordering::Relaxed) {
            return Err(ProviderError::Cancelled);
        }
        let status = response.status();
        let text = response
            .text()
            .map_err(|error| failed(&self.api_key, &error.to_string()))?;
        if cancel.load(Ordering::Relaxed) {
            return Err(ProviderError::Cancelled);
        }
        if !status.is_success() {
            let message = error_message(&text)
                .unwrap_or_else(|| "the image service rejected the request".to_string());
            return Err(failed(&self.api_key, &message));
        }
        png_from_images_body(&text)
    }
}

fn failed(secret: &str, message: &str) -> ProviderError {
    let scrubbed = redact(message, secret);
    if leaks_credential(&scrubbed, secret) {
        return ProviderError::Failed("the image service rejected the credentials".to_string());
    }
    ProviderError::Failed(scrubbed)
}

/// OpenAI's error text can include the start and end of a rejected key.
/// That text is not shown.
fn leaks_credential(text: &str, secret: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("api key") || lower.contains("api_key") {
        return true;
    }
    secret.len() >= 8 && text.contains(&secret[..8])
}

/// Generations for a prompt. Edits when a reference PNG is attached.
fn request_json(request: &GenerationRequest) -> Result<(&'static str, Value), ProviderError> {
    let size = format!("{}x{}", request.width, request.height);
    let mut body = json!({
        "model": MODEL,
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

fn data_url(png: &[u8]) -> Result<String, ProviderError> {
    let encoded = STANDARD.encode(png);
    let url = format!("data:image/png;base64,{encoded}");
    if url.chars().count() > MAX_IMAGE_URL_CHARS {
        return Err(ProviderError::Failed(
            "the reference image is too large to send".to_string(),
        ));
    }
    Ok(url)
}

pub(crate) fn png_from_images_body(body: &str) -> Result<Vec<u8>, ProviderError> {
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
    let bytes = STANDARD
        .decode(b64.trim())
        .map_err(|_| ProviderError::Malformed)?;
    if bytes.is_empty() {
        return Err(ProviderError::Malformed);
    }
    Ok(bytes)
}

fn error_message(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    value
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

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
            width: 256,
            height: 256,
        };
        let (path, body) = request_json(&prompt).unwrap();
        assert_eq!(path, "images/generations");
        let text = body.to_string();
        assert!(!text.contains(secret));
        assert_eq!(body["model"], MODEL);
        assert_eq!(body["output_format"], "png");
        assert!(body.get("images").is_none());

        let with_reference = GenerationRequest {
            reference_png: Some(tiny_png()),
            ..prompt
        };
        let (path, body) = request_json(&with_reference).unwrap();
        assert_eq!(path, "images/edits");
        let url = body["images"][0]["image_url"].as_str().unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
        assert!(!body.to_string().contains(secret));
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
            width: 256,
            height: 256,
        };
        let cancelled = provider
            .generate(&request, &AtomicBool::new(true))
            .unwrap_err();
        assert_eq!(cancelled, ProviderError::Cancelled);
        let refused = provider
            .generate(&request, &AtomicBool::new(false))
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
}
