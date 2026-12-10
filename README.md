# Lascaux

Lascaux is a raster image editor. The editing engine is a library. The desktop, the browser, and the CLI are clients of the editing engine.

`lascaux-core` resizes, rotates, and blurs a document. It opens a document from PNG bytes and exports a document to PNG bytes. `lascaux-engine` runs resize, rotate, and blur as commands and can undo and redo them. `lascaux-cli` runs those three edits, a JSON command, and a workflow file.

## Desktop and browser

`lascaux` opens a window on the current document. The window sends resize, rotate, blur, undo, and redo to the session. From `apps/lascaux`, `trunk serve` opens that same window in a browser.

The File menu has New, Open, and Export. New asks for a width and a height and starts a blank document. Open reads a PNG file. Export saves the current document as a PNG file. New and Open clear undo and redo. The side panel shows the file name. A `*` after the name means the document has edits that were not exported. New and Open ask before they discard those edits. Closing the desktop window asks too. Closing the browser tab shows the browser's leave-page warning.

The canvas fits the whole document in the window. The mouse wheel and a pinch zoom around the pointer. The Hand tool and Space+drag pan the document. The Zoom tool zooms in one step at the click, and Alt+click zooms out one step. Zoom runs from 1% to 12800%. The View menu has Fit on Screen and Actual Size. Actual Size shows one document pixel per screen pixel. The line under the canvas shows the zoom and the document size. A checkerboard shows through transparent pixels. Exports never include it. New and Open fit the new document. Zoom and pan never change the document, its history, or its unsaved state.

`lascaux-ui` defines the `Platform` trait for file access. The window asks the platform for PNG bytes to open and hands it PNG bytes to save. The desktop shell implements `Platform` with native file dialogs and the filesystem. The browser shell implements it with a file input and a download. Each request gets one `Reply`. A reply dropped without an answer counts as a cancel.

`cargo run -p lascaux` opens the window.

## CLI

`lascaux-cli` accepts these commands.

- `lascaux-cli resize INPUT --width W --height H -o OUTPUT`
- `lascaux-cli rotate INPUT --degrees D -o OUTPUT`
- `lascaux-cli blur INPUT --radius R -o OUTPUT`
- `lascaux-cli execute INPUT --command JSON -o OUTPUT`
- `lascaux-cli run WORKFLOW`

`run` reads a workflow file like this.

```json
{
  "input": "in.png",
  "commands": [{ "type": "resize", "width": 1, "height": 1 }],
  "output": "out.png"
}
```

Paths in the file are opened as given. A relative path uses the working directory. The commands run in order on one session. A later command sees the earlier edit. The CLI writes the output only after every command succeeds. Success exits 0. A failure leaves that path absent, exits non-zero, and prints the reason on stderr.

## Crates

The workspace has five crates.

- `lascaux-core` depends on no other workspace crate.
- `lascaux-engine` depends only on `lascaux-core`.
- `lascaux-ui` depends only on `lascaux-engine`.
- `lascaux` depends only on `lascaux-ui`. The binary name is `lascaux`. This crate is the desktop and WebAssembly shell.
- `lascaux-cli` depends only on `lascaux-engine`. The binary name is `lascaux-cli`.

## Check commands

Run each command from the repository root.

1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test --workspace`
4. `cargo check -p lascaux --target wasm32-unknown-unknown`

From `apps/lascaux`, run `trunk build`.
