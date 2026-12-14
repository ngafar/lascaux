//! Browser entry for the same editor window.
//!
//! [`WebHandle`] owns the runner. [`HANDLE`] keeps that owner alive after
//! [`WebHandle::start`] returns.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use lascaux_studio::{EncodedStudio, FileAssociation, StudioImage};
use lascaux_ui::{
    DocumentId, FileEvent, GenerationAvailability, LoadedStudio, PersistReply, Platform,
    ProjectDestinations, ProjectSave, Reply, StudioStored, WebRunner,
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
        let writer = acquire_studio_writer().await;
        let mut boot = load_studio_db().await;
        boot.writer = writer;
        let platform = WebPlatform::new(boot)?;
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
    boot: RefCell<Option<Result<Option<LoadedStudio>, String>>>,
    /// Handles loaded from IndexedDB, applied when the studio is restored.
    handles: RefCell<BTreeMap<u64, web_sys::FileSystemFileHandle>>,
    writer: bool,
    /// Blob names checked while this page has been open.
    trusted: Rc<RefCell<BTreeSet<String>>>,
}

impl WebPlatform {
    /// Installs the page's `beforeunload` listener.
    fn new(boot: StudioBoot) -> Result<Self, JsValue> {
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
            boot: RefCell::new(Some(match boot.image {
                Ok(Some(image)) => {
                    let stored =
                        lascaux_studio::checkpoint_generation(&image.manifest).unwrap_or(0);
                    Ok(Some(LoadedStudio {
                        generation: boot.generation.max(stored),
                        image,
                    }))
                }
                Ok(None) => Ok(None),
                Err(error) => Err(error),
            })),
            handles: RefCell::new(boot.handles),
            writer: boot.writer,
            trusted: Rc::new(RefCell::new(boot.trusted)),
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
        // The file input does not grant a writable handle. Registering the
        // document anyway lets a later save keep the handle the user picks.
        // A project open does not take another document's handle.
        self.project.borrow_mut().bind(document, bound);
    }

    fn release_document(&self, document: DocumentId) {
        self.project.borrow_mut().release(document);
    }

    fn retire_studio(&self) {
        self.project.borrow_mut().clear();
        self.handles.borrow_mut().clear();
    }

    fn studio_write_is_async(&self) -> bool {
        true
    }

    fn set_unsaved(&self, unsaved: bool) {
        self.unsaved.set(unsaved);
    }

    fn stores_studio(&self) -> bool {
        true
    }

    fn load_studio(&self) -> Result<Option<LoadedStudio>, String> {
        self.boot.borrow_mut().take().unwrap_or(Ok(None))
    }

    fn studio_is_writer(&self) -> bool {
        self.writer
    }

    fn save_studio(&self, generation: u64, encoded: EncodedStudio, reply: PersistReply) {
        if !self.writer {
            reply.fail(
                "Another Lascaux window is using this studio. This window will not change it."
                    .to_string(),
            );
            return;
        }
        let handles = self
            .project
            .borrow()
            .stored()
            .into_iter()
            .map(|(id, handle)| (id, handle.clone()))
            .collect();
        let trusted = Rc::clone(&self.trusted);
        let known = trusted.borrow().clone();
        spawn_local(async move {
            match save_studio_db(generation, &encoded, handles, known).await {
                Ok((StudioStored::Stored, verified)) => {
                    *trusted.borrow_mut() = verified;
                    reply.succeed();
                }
                Ok((StudioStored::Stale { committed }, _)) => reply.stale(committed),
                Err(error) => reply.fail(error),
            }
        });
    }

    fn save_studio_now(
        &self,
        _generation: u64,
        _encoded: EncodedStudio,
    ) -> Result<StudioStored, String> {
        if !self.writer {
            return Err(
                "Another Lascaux window is using this studio. This window will not change it."
                    .to_string(),
            );
        }
        Err("the browser studio is still being stored".to_string())
    }

    fn file_association(&self, document: DocumentId) -> FileAssociation {
        if self.project.borrow().destination(document).is_some() {
            FileAssociation::Browser
        } else {
            FileAssociation::None
        }
    }

    fn restore_file(&self, document: DocumentId, association: &FileAssociation) -> bool {
        match association {
            FileAssociation::Browser => {
                let Some(handle) = self.handles.borrow_mut().remove(&document.raw()) else {
                    return false;
                };
                self.project.borrow_mut().insert(document, handle);
                true
            }
            FileAssociation::Path(_) => false,
            FileAssociation::None => {
                self.bind_opened_project(document, false);
                true
            }
        }
    }

    fn save_backup(&self, file_name: String, bytes: Vec<u8>, reply: Reply) {
        spawn_local(async move {
            let event = match store_with_picker(
                &file_name,
                &bytes,
                "Lascaux studio",
                ".lascaux-studio",
                "application/octet-stream",
            )
            .await
            {
                PickerStore::Stored(_) => FileEvent::Exported { file_name },
                PickerStore::Cancelled => FileEvent::Cancelled,
                PickerStore::Download => {
                    download_started(file_name, &bytes, "application/octet-stream")
                }
                PickerStore::Failed(error) => FileEvent::Failed(format!(
                    "could not save the studio backup: {}",
                    describe(&error)
                )),
            };
            reply.send(event);
        });
    }

    fn open_backup(&self, reply: Reply) {
        pick_file(".lascaux-studio,application/octet-stream", reply);
    }
}

struct StudioBoot {
    image: Result<Option<StudioImage>, String>,
    generation: u64,
    handles: BTreeMap<u64, web_sys::FileSystemFileHandle>,
    writer: bool,
    trusted: BTreeSet<String>,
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

const STUDIO_DB: &str = "lascaux-studio";

async fn load_studio_db() -> StudioBoot {
    match read_studio_db().await {
        Ok((image, handles, generation)) => {
            let trusted = image
                .as_ref()
                .map(|image| image.blobs.iter().map(|(hash, _)| hash.clone()).collect())
                .unwrap_or_default();
            StudioBoot {
                image: Ok(image),
                generation,
                handles,
                writer: true,
                trusted,
            }
        }
        Err(error) => StudioBoot {
            image: Err(error),
            generation: 0,
            handles: BTreeMap::new(),
            writer: true,
            trusted: BTreeSet::new(),
        },
    }
}

async fn read_studio_db() -> Result<
    (
        Option<StudioImage>,
        BTreeMap<u64, web_sys::FileSystemFileHandle>,
        u64,
    ),
    String,
> {
    let db = open_studio_db().await.map_err(|error| describe(&error))?;
    let tx = db
        .transaction_with_str_sequence_and_mode(
            &js_sys::Array::of3(
                &JsValue::from_str("meta"),
                &JsValue::from_str("blobs"),
                &JsValue::from_str("handles"),
            ),
            web_sys::IdbTransactionMode::Readonly,
        )
        .map_err(|error| describe(&error))?;
    let meta = tx.object_store("meta").map_err(|error| describe(&error))?;
    let meta_generation = idb_string(
        &meta
            .get(&JsValue::from_str("generation"))
            .map_err(|error| describe(&error))?,
    )
    .await
    .and_then(|text| text.parse::<u64>().ok())
    .unwrap_or(0);
    let current = idb_bytes(
        &meta
            .get(&JsValue::from_str("current"))
            .map_err(|error| describe(&error))?,
    )
    .await;
    let previous = idb_bytes(
        &meta
            .get(&JsValue::from_str("previous"))
            .map_err(|error| describe(&error))?,
    )
    .await;
    let blobs = idb_pairs(&tx.object_store("blobs").map_err(|error| describe(&error))?)
        .await
        .map_err(|error| describe(&error))?;
    let handles = idb_pairs(
        &tx.object_store("handles")
            .map_err(|error| describe(&error))?,
    )
    .await
    .map_err(|error| describe(&error))?;
    let blob_bytes: Vec<(String, Vec<u8>)> = blobs
        .into_iter()
        .filter_map(|(key, value)| bytes_of(&value).map(|bytes| (key, bytes)))
        .collect();
    let current_handles = checkpoint_handles(&handles, "c-");
    let previous_handles = checkpoint_handles(&handles, "p-");
    let had_record = current.is_some() || previous.is_some();
    let high = meta_generation
        .max(manifest_generation(current.as_deref()))
        .max(manifest_generation(previous.as_deref()));
    if let Some(bytes) = current {
        match studio_from_manifest(&bytes, &blob_bytes) {
            Ok(image) => return Ok((Some(image), current_handles, high)),
            Err(error) if error == "unsupported studio version" => return Err(error),
            Err(_) => {}
        }
    }
    if let Some(bytes) = previous
        && let Ok(image) = studio_from_manifest(&bytes, &blob_bytes)
    {
        return Ok((Some(image), previous_handles, high));
    }
    if had_record {
        return Err("the studio file is damaged".to_string());
    }
    Ok((None, BTreeMap::new(), high))
}

fn manifest_generation(bytes: Option<&[u8]>) -> u64 {
    bytes
        .and_then(|bytes| lascaux_studio::checkpoint_generation(bytes).ok())
        .unwrap_or(0)
}

fn studio_from_manifest(
    manifest: &[u8],
    blobs: &[(String, Vec<u8>)],
) -> Result<StudioImage, String> {
    if manifest.is_empty() {
        return Err("the studio file is damaged".to_string());
    }
    let image = StudioImage {
        manifest: manifest.to_vec(),
        blobs: blobs.to_vec(),
    };
    lascaux_studio::restore_studio(&image).map_err(|error| error.to_string())?;
    Ok(image)
}

async fn save_studio_db(
    generation: u64,
    encoded: &EncodedStudio,
    handles: Vec<(u64, web_sys::FileSystemFileHandle)>,
    mut trusted: BTreeSet<String>,
) -> Result<(StudioStored, BTreeSet<String>), String> {
    if encoded.manifest.is_empty() {
        return Err("refusing to replace the studio with an empty write".to_string());
    }
    let db = open_studio_db().await.map_err(|error| describe(&error))?;
    let tx = db
        .transaction_with_str_sequence_and_mode(
            &js_sys::Array::of3(
                &JsValue::from_str("meta"),
                &JsValue::from_str("blobs"),
                &JsValue::from_str("handles"),
            ),
            web_sys::IdbTransactionMode::Readwrite,
        )
        .map_err(|error| describe(&error))?;
    let meta = tx.object_store("meta").map_err(|error| describe(&error))?;
    let stored_generation = idb_string(
        &meta
            .get(&JsValue::from_str("generation"))
            .map_err(|error| describe(&error))?,
    )
    .await
    .and_then(|text| text.parse::<u64>().ok())
    .unwrap_or(0);
    let current_generation = idb_bytes(
        &meta
            .get(&JsValue::from_str("current"))
            .map_err(|error| describe(&error))?,
    )
    .await
    .as_deref()
    .and_then(|bytes| lascaux_studio::checkpoint_generation(bytes).ok())
    .unwrap_or(0);
    let stored_generation = stored_generation.max(current_generation);
    if generation < stored_generation {
        let _ = tx.abort();
        return Ok((
            StudioStored::Stale {
                committed: stored_generation,
            },
            trusted,
        ));
    }
    let current = idb_bytes(
        &meta
            .get(&JsValue::from_str("current"))
            .map_err(|error| describe(&error))?,
    )
    .await;
    let previous = idb_bytes(
        &meta
            .get(&JsValue::from_str("previous"))
            .map_err(|error| describe(&error))?,
    )
    .await;
    let blob_store = tx.object_store("blobs").map_err(|error| describe(&error))?;
    let stored_blobs = idb_pairs(&blob_store)
        .await
        .map_err(|error| describe(&error))?;
    let blob_bytes: Vec<(String, Vec<u8>)> = stored_blobs
        .iter()
        .filter_map(|(key, value)| bytes_of(value).map(|bytes| (key.clone(), bytes)))
        .collect();
    if let Some(bytes) = current.as_ref()
        && studio_from_manifest(bytes, &[])
            .is_err_and(|error| error == "unsupported studio version")
    {
        return Err("unsupported studio version".to_string());
    }
    let current_complete = current
        .as_ref()
        .is_some_and(|bytes| studio_from_manifest(bytes, &blob_bytes).is_ok());
    let handle_store = tx
        .object_store("handles")
        .map_err(|error| describe(&error))?;
    let existing_handles = idb_pairs(&handle_store)
        .await
        .map_err(|error| describe(&error))?;
    let previous_handles = if current_complete {
        checkpoint_handles(&existing_handles, "c-")
    } else {
        checkpoint_handles(&existing_handles, "p-")
    };
    trusted = verify_checkpoint(&encoded.manifest, &encoded.blobs, &blob_bytes, trusted)?;
    if current_complete && let Some(bytes) = current.as_ref() {
        let array = js_sys::Uint8Array::from(bytes.as_slice());
        meta.put_with_key(&array, &JsValue::from_str("previous"))
            .map_err(|error| describe(&error))?;
    }
    let array = js_sys::Uint8Array::from(encoded.manifest.as_slice());
    meta.put_with_key(&array, &JsValue::from_str("current"))
        .map_err(|error| describe(&error))?;
    meta.put_with_key(
        &JsValue::from_str(&generation.to_string()),
        &JsValue::from_str("generation"),
    )
    .map_err(|error| describe(&error))?;
    for (hash, bytes) in &encoded.blobs {
        let array = js_sys::Uint8Array::from(bytes.as_slice());
        blob_store
            .put_with_key(&array, &JsValue::from_str(hash))
            .map_err(|error| describe(&error))?;
    }
    handle_store.clear().map_err(|error| describe(&error))?;
    for (id, handle) in &previous_handles {
        handle_store
            .put_with_key(handle, &JsValue::from_str(&format!("p-{id}")))
            .map_err(|error| describe(&error))?;
    }
    for (id, handle) in &handles {
        handle_store
            .put_with_key(handle, &JsValue::from_str(&format!("c-{id}")))
            .map_err(|error| describe(&error))?;
    }
    let mut keep = lascaux_studio::referenced_blobs(&encoded.manifest).unwrap_or_default();
    let previous_manifest = if current_complete { current } else { previous };
    if let Some(bytes) = previous_manifest.as_ref()
        && let Ok(hashes) = lascaux_studio::referenced_blobs(bytes)
    {
        keep.extend(hashes);
    }
    let blob_keys = idb_pairs(&blob_store)
        .await
        .map_err(|error| describe(&error))?;
    for (key, _) in blob_keys {
        if !keep.contains(&key) {
            blob_store
                .delete(&JsValue::from_str(&key))
                .map_err(|error| describe(&error))?;
        }
    }
    idb_transaction_done(&tx)
        .await
        .map_err(|error| describe(&error))?;
    Ok((StudioStored::Stored, trusted))
}

fn verify_checkpoint(
    manifest: &[u8],
    supplied: &[(String, Vec<u8>)],
    stored: &[(String, Vec<u8>)],
    mut trusted: BTreeSet<String>,
) -> Result<BTreeSet<String>, String> {
    let needed = lascaux_studio::referenced_blobs(manifest).map_err(|error| error.to_string())?;
    for hash in needed {
        if let Some((_, bytes)) = supplied.iter().find(|(name, _)| name == &hash) {
            if !lascaux_studio::blob_matches(&hash, bytes) {
                return Err("the studio file is damaged".to_string());
            }
            trusted.insert(hash);
            continue;
        }
        if trusted.contains(&hash) && stored.iter().any(|(name, _)| name == &hash) {
            continue;
        }
        let Some((_, bytes)) = stored.iter().find(|(name, _)| name == &hash) else {
            return Err("the studio is missing stored pixels".to_string());
        };
        if !lascaux_studio::blob_matches(&hash, bytes) {
            return Err("the studio file is damaged".to_string());
        }
        trusted.insert(hash);
    }
    Ok(trusted)
}

async fn acquire_studio_writer() -> bool {
    let Ok(window) = window() else {
        return false;
    };
    let locks = js_sys::Reflect::get(window.navigator().as_ref(), &JsValue::from_str("locks"))
        .unwrap_or(JsValue::UNDEFINED);
    // No lock manager means this tab cannot prove it is the only writer.
    if locks.is_undefined() || locks.is_null() {
        return false;
    }
    let Ok(request) = js_sys::Reflect::get(&locks, &JsValue::from_str("request")) else {
        return false;
    };
    let Ok(request) = request.dyn_into::<js_sys::Function>() else {
        return false;
    };
    let options = js_sys::Object::new();
    let _ = js_sys::Reflect::set(
        &options,
        &JsValue::from_str("mode"),
        &JsValue::from_str("exclusive"),
    );
    let _ = js_sys::Reflect::set(&options, &JsValue::from_str("ifAvailable"), &JsValue::TRUE);
    // The callback settles this promise with true when it holds the lock and
    // false when another tab already holds it. A missing answer is not a grant.
    let resolve_slot: Rc<RefCell<Option<js_sys::Function>>> = Rc::new(RefCell::new(None));
    let install = Rc::clone(&resolve_slot);
    let answered = js_sys::Promise::new(&mut |resolve, _reject| {
        *install.borrow_mut() = Some(resolve);
    });
    let callback = Closure::<dyn FnMut(JsValue) -> js_sys::Promise>::new(move |lock: JsValue| {
        let held = !lock.is_null() && !lock.is_undefined();
        if let Some(resolve) = resolve_slot.borrow_mut().take() {
            let _ = resolve.call1(&JsValue::UNDEFINED, &JsValue::from_bool(held));
        }
        if held {
            js_sys::Promise::new(&mut |_resolve, _reject| {})
        } else {
            js_sys::Promise::resolve(&JsValue::UNDEFINED)
        }
    });
    if request
        .call3(
            &locks,
            &JsValue::from_str("lascaux-studio"),
            &options,
            callback.as_ref().unchecked_ref(),
        )
        .is_err()
    {
        return false;
    }
    let timed_out = js_sys::Promise::new(&mut |resolve, _reject| {
        let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 2_000);
    });
    let raced = js_sys::Promise::race(&js_sys::Array::of2(&answered, &timed_out));
    let granted = JsFuture::from(raced)
        .await
        .ok()
        .and_then(|value| value.as_bool())
        == Some(true);
    if granted {
        callback.forget();
    }
    granted
}

fn checkpoint_handles(
    pairs: &[(String, JsValue)],
    prefix: &str,
) -> BTreeMap<u64, web_sys::FileSystemFileHandle> {
    let mut handles = BTreeMap::new();
    for (key, value) in pairs {
        let id_text = if prefix.is_empty() {
            if !key.chars().all(|character| character.is_ascii_digit()) {
                continue;
            }
            key.as_str()
        } else {
            let Some(rest) = key.strip_prefix(prefix) else {
                continue;
            };
            rest
        };
        let Ok(id) = id_text.parse::<u64>() else {
            continue;
        };
        if let Ok(handle) = value.clone().dyn_into::<web_sys::FileSystemFileHandle>() {
            handles.insert(id, handle);
        }
    }
    if prefix == "c-" && handles.is_empty() {
        return checkpoint_handles(pairs, "");
    }
    handles
}

async fn idb_string(request: &web_sys::IdbRequest) -> Option<String> {
    idb_request(request)
        .await
        .ok()
        .and_then(|value| value.as_string())
}

async fn open_studio_db() -> Result<web_sys::IdbDatabase, JsValue> {
    let factory = window()?
        .indexed_db()?
        .ok_or_else(|| JsValue::from_str("indexedDB is not available"))?;
    let request = factory.open_with_u32(STUDIO_DB, 1)?;
    let on_upgrade = Closure::wrap(Box::new(move |event: web_sys::IdbVersionChangeEvent| {
        let Some(target) = event.target() else {
            return;
        };
        let Ok(open) = target.dyn_into::<web_sys::IdbOpenDbRequest>() else {
            return;
        };
        let Ok(result) = open.result() else {
            return;
        };
        let Ok(db) = result.dyn_into::<web_sys::IdbDatabase>() else {
            return;
        };
        let _ = db.create_object_store("meta");
        let _ = db.create_object_store("blobs");
        let _ = db.create_object_store("handles");
    }) as Box<dyn FnMut(web_sys::IdbVersionChangeEvent)>);
    request.set_onupgradeneeded(Some(on_upgrade.as_ref().unchecked_ref()));
    on_upgrade.forget();
    let result = idb_request(&request).await?;
    result.dyn_into::<web_sys::IdbDatabase>()
}

async fn idb_request(request: &web_sys::IdbRequest) -> Result<JsValue, JsValue> {
    let promise = js_sys::Promise::new(&mut |resolve, reject| {
        let on_success = Closure::once(move |event: web_sys::Event| {
            let value = event
                .target()
                .and_then(|target| target.dyn_into::<web_sys::IdbRequest>().ok())
                .and_then(|request| request.result().ok())
                .unwrap_or(JsValue::NULL);
            let _ = resolve.call1(&JsValue::NULL, &value);
        });
        let on_error = Closure::once(move |_event: web_sys::Event| {
            let _ = reject.call1(
                &JsValue::NULL,
                &JsValue::from_str("indexedDB request failed"),
            );
        });
        request.set_onsuccess(Some(on_success.as_ref().unchecked_ref()));
        request.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        on_success.forget();
        on_error.forget();
    });
    JsFuture::from(promise).await
}

async fn idb_bytes(request: &web_sys::IdbRequest) -> Option<Vec<u8>> {
    idb_request(request)
        .await
        .ok()
        .and_then(|value| bytes_of(&value))
}

fn bytes_of(value: &JsValue) -> Option<Vec<u8>> {
    value
        .dyn_ref::<js_sys::Uint8Array>()
        .map(|array| array.to_vec())
}

async fn idb_pairs(store: &web_sys::IdbObjectStore) -> Result<Vec<(String, JsValue)>, JsValue> {
    let request = store.open_cursor()?;
    let collected = Rc::new(RefCell::new(Vec::new()));
    let promise = js_sys::Promise::new(&mut |resolve, reject| {
        let collected = Rc::clone(&collected);
        let on_row = Closure::wrap(Box::new(move |event: web_sys::Event| {
            let Some(request) = event
                .target()
                .and_then(|target| target.dyn_into::<web_sys::IdbRequest>().ok())
            else {
                let _ = reject.call1(
                    &JsValue::NULL,
                    &JsValue::from_str("indexedDB cursor failed"),
                );
                return;
            };
            let Ok(result) = request.result() else {
                let _ = reject.call1(
                    &JsValue::NULL,
                    &JsValue::from_str("indexedDB cursor failed"),
                );
                return;
            };
            if result.is_null() || result.is_undefined() {
                let _ = resolve.call0(&JsValue::NULL);
                return;
            }
            let Ok(cursor) = result.dyn_into::<web_sys::IdbCursorWithValue>() else {
                let _ = reject.call1(
                    &JsValue::NULL,
                    &JsValue::from_str("indexedDB cursor failed"),
                );
                return;
            };
            let key = cursor
                .key()
                .ok()
                .and_then(|key| key.as_string())
                .unwrap_or_default();
            let value = cursor.value().unwrap_or(JsValue::NULL);
            collected.borrow_mut().push((key, value));
            let _ = cursor.continue_();
        }) as Box<dyn FnMut(web_sys::Event)>);
        request.set_onsuccess(Some(on_row.as_ref().unchecked_ref()));
        on_row.forget();
    });
    JsFuture::from(promise).await?;
    Ok(collected.take())
}

async fn idb_transaction_done(tx: &web_sys::IdbTransaction) -> Result<(), JsValue> {
    let promise = js_sys::Promise::new(&mut |resolve, reject| {
        let on_done = Closure::once(move || {
            let _ = resolve.call0(&JsValue::NULL);
        });
        let reject_abort = reject.clone();
        let on_error = Closure::once(move |_event: web_sys::Event| {
            let _ = reject.call1(
                &JsValue::NULL,
                &JsValue::from_str("indexedDB transaction failed"),
            );
        });
        let on_abort = Closure::once(move |_event: web_sys::Event| {
            let _ = reject_abort.call1(
                &JsValue::NULL,
                &JsValue::from_str("indexedDB transaction failed"),
            );
        });
        tx.set_oncomplete(Some(on_done.as_ref().unchecked_ref()));
        tx.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        tx.set_onabort(Some(on_abort.as_ref().unchecked_ref()));
        on_done.forget();
        on_error.forget();
        on_abort.forget();
    });
    JsFuture::from(promise).await.map(|_| ())
}
