//! Browser entry for the same editor window.
//!
//! [`WebHandle`] owns the runner. [`HANDLE`] keeps that owner alive after
//! [`WebHandle::start`] returns.

use std::cell::RefCell;

use lascaux_ui::WebRunner;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::spawn_local;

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
        lascaux_ui::run_web(&self.runner, canvas).await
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

fn canvas() -> web_sys::HtmlCanvasElement {
    let element = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id(CANVAS_ID))
        .unwrap_or_else(|| panic!("missing canvas {CANVAS_ID}"));
    element
        .dyn_into()
        .unwrap_or_else(|_| panic!("#{CANVAS_ID} is not a canvas"))
}
