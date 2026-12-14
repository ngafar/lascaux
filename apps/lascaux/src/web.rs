//! Browser entry for the same editor window.
//!
//! [`WebHandle`] owns the runner. [`HANDLE`] keeps that owner alive after
//! [`WebHandle::start`] returns.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use lascaux_ui::{
    DocumentId, FileEvent, GenerationAvailability, Platform, ProjectDestinations, ProjectSave,
    Reply, WebRunner,
};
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

fn prevent_browser_shortcuts(canvas: &web_sys::HtmlCanvasElement) -> Result<(), JsValue> {
    let listener =
        Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(|event: web_sys::KeyboardEvent| {
            let claim = (event.ctrl_key() || event.meta_key())
                && matches!(
                    event.key().as_str(),
                    "n" | "N"
                        | "o"
                        | "O"
                        | "s"
                        | "S"
                        | "z"
                        | "Z"
                        | "a"
                        | "A"
                        | "d"
                        | "D"
                        | "i"
                        | "I"
                        | "0"
                        | "1"
                );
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
    /// Writable handle from a confirmed project save, one per document.
    /// Opening a file through the file input does not produce one.
    project: Rc<RefCell<ProjectDestinations<web_sys::FileSystemFileHandle>>>,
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
        Ok(Self {
            unsaved,
            project: Rc::new(RefCell::new(ProjectDestinations::default())),
        })
    }
}

impl Platform for WebPlatform {
    fn generation_availability(&self) -> GenerationAvailability {
        // The Images API cannot be called from the page without exposing the key.
        GenerationAvailability::Unavailable(
            "Image generation runs in the desktop app and the CLI. This browser build does not send the canvas or the prompt to OpenAI.",
        )
    }

    fn open_file(&self, reply: Reply) {
        pick_file(".png,.lascaux,image/png", reply);
    }

    fn import_png(&self, reply: Reply) {
        pick_file(".png,image/png", reply);
    }

    fn export_png(&self, file_name: String, bytes: Vec<u8>, reply: Reply) {
        spawn_local(async move {
            let event =
                match store_with_picker(&file_name, &bytes, "PNG image", ".png", "image/png").await
                {
                    PickerStore::Stored(_) => FileEvent::Exported { file_name },
                    PickerStore::Cancelled => FileEvent::Cancelled,
                    PickerStore::Download => download_started(file_name, &bytes, "image/png"),
                    PickerStore::Failed(error) => FileEvent::Failed(format!(
                        "could not export {file_name}: {}",
                        describe(&error)
                    )),
                };
            reply.send(event);
        });
    }

    fn save_project(&self, save: ProjectSave, bytes: Vec<u8>, reply: Reply) {
        let document = save.document();
        let suggested = match &save {
            ProjectSave::Save { suggested_name, .. }
            | ProjectSave::SaveAs { suggested_name, .. } => suggested_name.clone(),
        };
        let overwrite = matches!(save, ProjectSave::Save { .. });
        let project = Rc::clone(&self.project);
        let existing = if overwrite {
            project.borrow().destination(document).cloned()
        } else {
            None
        };
        spawn_local(async move {
            if let Some(handle) = existing {
                let name = handle_name(&handle);
                let event = match write_handle(&handle, &bytes).await {
                    Ok(()) => FileEvent::ProjectSaved { file_name: name },
                    Err(error) if is_abort(&error) => FileEvent::Cancelled,
                    Err(error) => {
                        FileEvent::Failed(format!("could not save {name}: {}", describe(&error)))
                    }
                };
                reply.send(event);
                return;
            }
            let event = match store_with_picker(
                &suggested,
                &bytes,
                "Lascaux project",
                ".lascaux",
                "application/zip",
            )
            .await
            {
                PickerStore::Stored(handle) => {
                    let file_name = handle_name(&handle);
                    project.borrow_mut().remember(document, handle);
                    FileEvent::ProjectSaved { file_name }
                }
                PickerStore::Cancelled => FileEvent::Cancelled,
                PickerStore::Download => download_started(suggested, &bytes, "application/zip"),
                PickerStore::Failed(error) => {
                    FileEvent::Failed(format!("could not save {suggested}: {}", describe(&error)))
                }
            };
            reply.send(event);
        });
    }

    fn bind_opened_project(&self, document: DocumentId, bound: bool) {
        // The file input does not grant a writable handle. A project open still
        // clears only this document, so another document keeps the handle it saved.
        if !bound {
            self.project.borrow_mut().bind(document, false);
        } else {
            self.project.borrow_mut().clear_pending();
        }
    }

    fn release_document(&self, document: DocumentId) {
        self.project.borrow_mut().release(document);
    }

    fn set_unsaved(&self, unsaved: bool) {
        self.unsaved.set(unsaved);
    }
}

enum PickerStore {
    Stored(web_sys::FileSystemFileHandle),
    Cancelled,
    Download,
    Failed(JsValue),
}

async fn store_with_picker(
    file_name: &str,
    bytes: &[u8],
    description: &str,
    extension: &str,
    mime: &str,
) -> PickerStore {
    if !picker_available() {
        return PickerStore::Download;
    }
    match pick_and_write(file_name, bytes, description, extension, mime).await {
        Ok(handle) => PickerStore::Stored(handle),
        Err(error) if is_abort(&error) => PickerStore::Cancelled,
        Err(error) if fallback_download(&error) => PickerStore::Download,
        Err(error) => PickerStore::Failed(error),
    }
}

fn picker_available() -> bool {
    web_sys::window()
        .and_then(|window| {
            js_sys::Reflect::get(&window, &JsValue::from_str("showSaveFilePicker")).ok()
        })
        .is_some_and(|value| value.is_function())
}

async fn pick_and_write(
    file_name: &str,
    bytes: &[u8],
    description: &str,
    extension: &str,
    mime: &str,
) -> Result<web_sys::FileSystemFileHandle, JsValue> {
    let window = window()?;
    let picker = js_sys::Reflect::get(&window, &JsValue::from_str("showSaveFilePicker"))?;
    let picker: js_sys::Function = picker.dyn_into()?;
    let options = picker_options(file_name, description, extension, mime)?;
    let promise = picker
        .call1(&window, &options)?
        .dyn_into::<js_sys::Promise>()?;
    let handle: web_sys::FileSystemFileHandle = JsFuture::from(promise).await?.dyn_into()?;
    write_handle(&handle, bytes).await?;
    Ok(handle)
}

fn picker_options(
    file_name: &str,
    description: &str,
    extension: &str,
    mime: &str,
) -> Result<JsValue, JsValue> {
    let accept = js_sys::Object::new();
    let extensions = js_sys::Array::of1(&JsValue::from_str(extension));
    js_sys::Reflect::set(&accept, &JsValue::from_str(mime), &extensions)?;
    let kind = js_sys::Object::new();
    js_sys::Reflect::set(
        &kind,
        &JsValue::from_str("description"),
        &JsValue::from_str(description),
    )?;
    js_sys::Reflect::set(&kind, &JsValue::from_str("accept"), &accept)?;
    let options = js_sys::Object::new();
    js_sys::Reflect::set(
        &options,
        &JsValue::from_str("suggestedName"),
        &JsValue::from_str(file_name),
    )?;
    js_sys::Reflect::set(
        &options,
        &JsValue::from_str("types"),
        &js_sys::Array::of1(&kind),
    )?;
    Ok(options.into())
}

async fn write_handle(handle: &web_sys::FileSystemFileHandle, bytes: &[u8]) -> Result<(), JsValue> {
    let writable = JsFuture::from(handle.create_writable()).await?;
    let write = js_sys::Reflect::get(&writable, &JsValue::from_str("write"))?
        .dyn_into::<js_sys::Function>()?;
    let data = js_sys::Uint8Array::from(bytes);
    let wrote = write
        .call1(&writable, &data)?
        .dyn_into::<js_sys::Promise>()?;
    JsFuture::from(wrote).await?;
    let close = js_sys::Reflect::get(&writable, &JsValue::from_str("close"))?
        .dyn_into::<js_sys::Function>()?;
    let closed = close.call0(&writable)?.dyn_into::<js_sys::Promise>()?;
    JsFuture::from(closed).await?;
    Ok(())
}

fn handle_name(handle: &web_sys::FileSystemFileHandle) -> String {
    let base: &web_sys::FileSystemHandle = handle.unchecked_ref();
    base.name()
}

fn is_abort(error: &JsValue) -> bool {
    error_name(error) == "AbortError"
}

fn fallback_download(error: &JsValue) -> bool {
    matches!(
        error_name(error).as_str(),
        "SecurityError" | "NotSupportedError" | "TypeError"
    )
}

fn error_name(error: &JsValue) -> String {
    js_sys::Reflect::get(error, &JsValue::from_str("name"))
        .ok()
        .and_then(|value| value.as_string())
        .unwrap_or_default()
}

fn download_started(file_name: String, bytes: &[u8], mime: &str) -> FileEvent {
    match download(&file_name, bytes, mime) {
        Ok(()) => FileEvent::DownloadStarted { file_name },
        Err(error) => FileEvent::Failed(format!(
            "could not download {file_name}: {}",
            describe(&error)
        )),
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

fn pick_file(accept: &str, reply: Reply) {
    let input = match file_input(accept) {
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

fn file_input(accept: &str) -> Result<web_sys::HtmlInputElement, JsValue> {
    let document = document()?;
    let input: web_sys::HtmlInputElement = document.create_element("input")?.unchecked_into();
    input.set_type("file");
    input.set_accept(accept);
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

/// The download starting is not confirmation that the user kept the file.
fn download(file_name: &str, bytes: &[u8], mime: &str) -> Result<(), JsValue> {
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(mime);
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
