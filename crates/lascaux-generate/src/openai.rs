//! OpenAI Images API. Native only. The key is read from the environment and
//! is not stored on the request.

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use crate::plan::flare_size_ok;
use crate::{GenerationRequest, ImageProvider, ProviderError, redact};

const MODEL: &str = "gpt-image-2.5-flare";
const DEFAULT_BASE: &str = "https://api.openai.com/v1";
/// `image_url` accepts at most this many characters, including the data-URL prefix.
const MAX_IMAGE_URL_CHARS: usize = 20_971_520;
/// Response JSON, including the base64 image, is not read past this many bytes.
const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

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
        // Cancel is checked around the request. The socket is not aborted, so a
        // request the service has accepted may still be billed.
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
        let text = read_body(response).map_err(|error| match error {
            ProviderError::Failed(message) => failed(&self.api_key, &message),
            other => other,
        })?;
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
    if !flare_size_ok(request.width, request.height) {
        return Err(ProviderError::Failed(
            "the requested size is not supported by the image service".to_string(),
        ));
    }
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

fn read_body(response: reqwest::blocking::Response) -> Result<String, ProviderError> {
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
            width: 1024,
            height: 1024,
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

        let illegal = GenerationRequest {
            prompt: "a red circle".to_string(),
            reference_png: None,
            width: 704,
            height: 704,
        };
        assert!(request_json(&illegal).is_err());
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
            .generate(&request, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(returned, png);
        let recorded = requests.recv_timeout(Duration::from_secs(5)).unwrap();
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
            .generate(&request, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(returned, png);
        let recorded = requests.recv_timeout(Duration::from_secs(5)).unwrap();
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
            .generate(&request, &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        assert_eq!(error, "the image service rejected the credentials");
        assert!(!error.contains(secret));

        let (base, _requests) = exchange(200, "x", Some(40_000_000));
        let provider = OpenAiProvider::with_endpoint(secret.to_string(), base).unwrap();
        let error = provider
            .generate(&request, &AtomicBool::new(false))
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
