//! Browser entry for the same editor window.
//!
//! [`WebHandle`] owns the runner. [`HANDLE`] keeps that owner alive after
//! [`WebHandle::start`] returns. [`WebPlatform`] opens PNG files with a file
//! input and exports them as downloads.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use lascaux_ui::{FileEvent, Platform, Reply, WebRunner};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::{JsFuture, spawn_local};

/// Id of the only canvas in `index.html`.
const CANVAS_ID: &str = "lascaux";

/// Browser owner of the editor.
#[derive(Clone)]
#[wasm_bindgen]
pub struct WebHandle {
    runner: WebRunner,
}

#[wasm_bindgen]
impl WebHandle {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            runner: WebRunner::new(),
        }
    }

    /// Starts the editor on `canvas`.
    pub async fn start(&self, canvas: web_sys::HtmlCanvasElement) -> Result<(), JsValue> {
        let platform = WebPlatform::new()?;
        prevent_browser_shortcuts(&canvas)?;
        lascaux_ui::run_web(&self.runner, canvas, Box::new(platform)).await
    }
}

thread_local! {
    static HANDLE: RefCell<Option<WebHandle>> = const { RefCell::new(None) };
}

pub fn start() {
    let handle = WebHandle::new();
    let canvas = canvas();
    HANDLE.with(|slot| {
        slot.borrow_mut().replace(handle.clone());
    });
    spawn_local(async move {
        handle
            .start(canvas)
            .await
            .expect("start Lascaux on the canvas");
    });
}

/// eframe already calls `preventDefault` for Ctrl/Cmd+O. N, Z, 0, and 1 would
/// otherwise open a tab, reset page zoom, or switch tabs.
fn prevent_browser_shortcuts(canvas: &web_sys::HtmlCanvasElement) -> Result<(), JsValue> {
    let listener =
        Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(|event: web_sys::KeyboardEvent| {
            let claim = (event.ctrl_key() || event.meta_key())
                && matches!(event.key().as_str(), "n" | "N" | "z" | "Z" | "0" | "1");
            if claim {
                event.prevent_default();
            }
        });
    canvas.add_event_listener_with_callback("keydown", listener.as_ref().unchecked_ref())?;
    listener.forget();
    Ok(())
}

fn canvas() -> web_sys::HtmlCanvasElement {
    let element = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id(CANVAS_ID))
        .unwrap_or_else(|| panic!("missing canvas {CANVAS_ID}"));
    element
        .dyn_into()
        .unwrap_or_else(|_| panic!("#{CANVAS_ID} is not a canvas"))
}

/// Browser file access. The page warns before it closes while edits are unsaved.
struct WebPlatform {
    unsaved: Rc<Cell<bool>>,
}

impl WebPlatform {
    /// Installs the page's `beforeunload` listener.
    fn new() -> Result<Self, JsValue> {
        let unsaved = Rc::new(Cell::new(false));
        let warn = {
            let unsaved = Rc::clone(&unsaved);
            Closure::<dyn FnMut(web_sys::BeforeUnloadEvent)>::new(
                move |event: web_sys::BeforeUnloadEvent| {
                    if unsaved.get() {
                        event.prevent_default();
                        // Browsers that predate prevent_default here prompt only when returnValue is set.
                        event.set_return_value("unsaved changes");
                    }
                },
            )
        };
        window()?
            .add_event_listener_with_callback("beforeunload", warn.as_ref().unchecked_ref())?;
        warn.forget();
        Ok(Self { unsaved })
    }
}

impl Platform for WebPlatform {
    fn open_png(&self, reply: Reply) {
        let input = match file_input() {
            Ok(input) => input,
            Err(error) => {
                reply.send(FileEvent::Failed(format!(
                    "could not show a file picker: {}",
                    describe(&error)
                )));
                return;
            }
        };
        let picked = input.clone();
        // The input fires `change` after a pick or `cancel` after a dismissal, never both.
        let answer = Closure::once_into_js(move |event: web_sys::Event| {
            picked.remove();
            let file = picked
                .files()
                .and_then(|files| files.get(0))
                .filter(|_| event.type_() == "change");
            match file {
                Some(file) => spawn_local(read(file, reply)),
                None => reply.send(FileEvent::Cancelled),
            }
        });
        input.set_onchange(Some(answer.unchecked_ref()));
        input.set_oncancel(Some(answer.unchecked_ref()));
        input.click();
    }

    fn export_png(&self, file_name: String, bytes: Vec<u8>, reply: Reply) {
        let event = match download(&file_name, &bytes) {
            Ok(()) => FileEvent::Exported { file_name },
            Err(error) => FileEvent::Failed(format!(
                "could not export {file_name}: {}",
                describe(&error)
            )),
        };
        reply.send(event);
    }

    fn set_unsaved(&self, unsaved: bool) {
        self.unsaved.set(unsaved);
    }
}

fn window() -> Result<web_sys::Window, JsValue> {
    web_sys::window().ok_or_else(|| JsValue::from_str("no window"))
}

fn document() -> Result<web_sys::Document, JsValue> {
    window()?
        .document()
        .ok_or_else(|| JsValue::from_str("no document"))
}

/// A hidden `<input type=file>` for PNG files, attached to the page body.
fn file_input() -> Result<web_sys::HtmlInputElement, JsValue> {
    let document = document()?;
    let input: web_sys::HtmlInputElement = document.create_element("input")?.unchecked_into();
    input.set_type("file");
    input.set_accept(".png,image/png");
    input.set_hidden(true);
    let body = document
        .body()
        .ok_or_else(|| JsValue::from_str("no body"))?;
    body.append_child(&input)?;
    Ok(input)
}

async fn read(file: web_sys::File, reply: Reply) {
    let file_name = file.name();
    let event = match JsFuture::from(file.array_buffer()).await {
        Ok(buffer) => FileEvent::Opened {
            file_name,
            bytes: js_sys::Uint8Array::new(&buffer).to_vec(),
        },
        Err(error) => {
            FileEvent::Failed(format!("could not read {file_name}: {}", describe(&error)))
        }
    };
    reply.send(event);
}

/// Starts a browser download of `bytes` as a PNG named `file_name`.
fn download(file_name: &str, bytes: &[u8]) -> Result<(), JsValue> {
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type("image/png");
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob)?;
    let anchor: web_sys::HtmlAnchorElement = document()?.create_element("a")?.unchecked_into();
    anchor.set_href(&url);
    anchor.set_download(file_name);
    anchor.click();
    // Revoking the URL during the click can cancel the download, so wait first.
    let revoke = Closure::once_into_js(move || {
        web_sys::Url::revoke_object_url(&url).ok();
    });
    window()?
        .set_timeout_with_callback_and_timeout_and_arguments_0(revoke.unchecked_ref(), 1_000)?;
    Ok(())
}

fn describe(error: &JsValue) -> String {
    match error.dyn_ref::<js_sys::Error>() {
        Some(error) => error.message().into(),
        None => error.as_string().unwrap_or_else(|| format!("{error:?}")),
    }
}
