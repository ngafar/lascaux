# Lascaux

Lascaux is a raster image editor. The editing engine is a library. The desktop, the browser, and the CLI are clients of the editing engine. Undo and redo keep earlier states until those states hold more than 512 MiB. The count is pixel bytes the current document does not share, plus mask bytes the current selection does not share. An inactive selection holds no mask bytes. A new edit drops the oldest undo states until the rest fit. `Session::with_history_budget` sets that limit.

`lascaux-core` resizes, rotates, and blurs a document. It opens and writes PNG bytes, and it opens and writes `.lascaux` project bytes. `lascaux-engine` runs resize, rotate, blur, layer edits, paint, and selection as commands and can undo and redo them. `lascaux-cli` runs those edits, a JSON command, a workflow file, a layer listing, PNG import as a layer, and image generation. The CLI reads and writes PNG and `.lascaux`. Image generation reads `OPENAI_API_KEY` or `GEMINI_API_KEY` from the environment, depending on the provider. The key is not written into a project, a command, or the program output.

## Desktop and browser

`lascaux` opens a workspace of floating windows. The window sends resize, rotate, blur, layer edits, paint, selection, undo, and redo to the session for the painting in front. From `apps/lascaux`, `trunk serve` opens that same workspace in a browser.

The menu bar has File, Edit, Select, Image, View, and Window. File has New, Open, Close, Import as Layer, Save, Save As, Export PNG, Backup Studio, and Restore Studio. Each open painting has its own window. The Window menu lists them. Toolbar, tool options, and layers are windows too. Layers follow the painting in front. The tool and the brush stay shared. Reset Layout restores the default arrangement. Restore Tools shows a tool window that was hidden. New asks for a width and a height and adds a blank document. Open reads a PNG file or a `.lascaux` project and adds it. Neither closes the documents already open. File → Close closes the document in front and asks first when that document has unsaved edits. The window's close control closes that view and leaves the document open, including its undo. The Window menu can show the view again. The other documents stay open, including their undo and their zoom. Import as Layer reads a PNG through the platform. It inserts one layer above the active layer at the top-left and selects that layer. Cancel leaves the document alone. Save and Save As write a `.lascaux` project. Export PNG writes a flat PNG. A new document starts with empty undo, redo, and selection. Save does not clear them. The documents already open keep theirs. Edit has Undo and Redo. Select has All, Deselect, and Inverse. Image has Resize, Rotate 90, Blur, and Generate. Resize and Blur ask for the new size or the radius before they run. Rotate 90 runs immediately. Generate opens a panel with a provider, a model, a prompt, a checkbox that sends the current canvas as a reference, and Generate and Cancel. The provider and the model stay selected until the window closes. A model that cannot take a reference disables that checkbox. A model that only edits an image keeps the checkbox on. An unavailable provider shows its reason and disables the request. The panel stays open while the image is requested, and the canvas keeps drawing. Cancel, a provider error, or a result that is not a usable image leaves the document and its history unchanged. A result is discarded when that document has been closed, or when the layer it was aimed above is gone. A result that arrives for an open document inserts one layer above that layer. If that document is on screen, the window selects the layer. The panel sends the canvas size. The OpenAI provider asks `gpt-image-2.5-flare` for a size with both sides multiples of 16, aspect from 1:3 through 3:1, neither side above 3840, and a pixel count from 655360 through 8294400, as close as those limits allow to the canvas. The Gemini provider asks for one inline PNG at the closest supported aspect ratio and a 1K, 2K, or 4K tier. Nano Banana 3 (`gemini-nano-banana-3`) and Nano Banana 2.1 (`gemini-nano-banana-2.1`) include the ratios 1:4, 4:1, 1:8, and 8:1. Nano Banana Pro (`gemini-3-pro-image`) uses the standard ratios. An 8K square is 8192 by 8192, past the 64000000 pixel PNG limit, so no model is asked for 8K. Nano Banana 3 is Gemini's default model. The returned image is resampled to the canvas with nearest-neighbor sampling and covers it. A different returned aspect is stretched to the canvas. The insert waits until a brush, eraser, marquee, or lasso gesture, and any open dialog, have finished, then checks the document and the target layer again. Cancel of an in-flight request waits until that request returns before another can start. The image service may still finish it and charge for it. The returned image is discarded and does not change the document. A result that is only waiting out a gesture or dialog can be cancelled immediately. Import as Layer still clips at the top-left and is not scaled. Another generation inserts another layer. Undo and redo restore that layer and do not send another request. The desktop window generates with OpenAI when `OPENAI_API_KEY` is set and with Gemini when `GEMINI_API_KEY` is set. The browser window lists both as unavailable and does not call them, so the keys stay off the page. View has Fit on Screen and Actual Size. Actual Size shows one document pixel per screen pixel.

The options bar names the active tool. With the Zoom tool it also has Fit on Screen and Actual Size. With Rectangular Marquee or Freehand Lasso it has Replace, Add, Subtract, and Intersect. The toolbar selects Brush, Eraser, Rectangular Marquee, Freehand Lasso, Hand, and Zoom. The properties column shows the file name, the width and height, and `8-bit RGBA`, then the layers, topmost first. A `*` after the name means the current revision has not been stored. A selection edit keeps the revision, so the `*` stays as it was. Undo of that edit restores the selection and leaves the `*` as it was. A confirmed `.lascaux` save clears the `*` for the revision that was written, including when a newer edit is already on screen. Undo back to that revision clears the `*`. Undo past it shows the `*` again, because the file on disk is the revision that was written. Export PNG never clears the `*`. A browser download that has only started does not clear the `*` either. The active layer is highlighted. New layer, duplicate, delete, rename, up, down, visibility, and opacity are in that column. Choosing a layer does not change the document or its history. The status line shows the zoom, the document size, and `8-bit RGBA`. A dialog error shows on the left of that line.

Closing one document asks when that document has unsaved edits, and the question names that document. The desktop and the browser restore the last studio on launch, including an empty one, and they store it again after edits and window moves. A `*` still means that painting's revision is not in its `.lascaux` file. Closing the desktop window stores the studio first and leaves those files unsaved. If that store fails, the window asks before quitting. Closing the browser tab warns while a studio write is still unfinished. [docs/residency.md](docs/residency.md) describes the studio file and the project file.

The canvas fits the whole document in the window. The mouse wheel and a pinch zoom around the pointer. The Hand tool and Space+drag pan the document. Space also pans while Rectangular Marquee or Freehand Lasso is selected, and it does not start a selection. The Zoom tool zooms in one step at the click, and Alt+click zooms out one step. Zoom runs from 1% to 12800%. A checkerboard shows through transparent pixels. Exports never include it. A selection outline is drawn over the image. Save and export do not include it. New and Open fit the document they add. Switching back restores the zoom and pan of the document that was already open. The tool, the brush, and the selection mode stay with the window. Zoom and pan never change the document, its history, or its unsaved state. The open documents share one 512 MiB history budget. A new edit trims history that no longer fits. Undo and redo do not, so restoring a smaller document can leave a larger redo above that share until the next edit. A view that is not visible releases its texture. A visible view keeps its texture and does not upload it again until the pixels change. Zoom and pan stay with that view. Dragging a title moves the window. Dragging inside the painting pans or paints. Dragging an edge resizes the window. Image → Resize changes the pixels and does not move the window. Save writes each document to its own file, using the destination captured when the save started. Closing the last document leaves an empty window, and New or Open adds another.

B selects Brush. E selects Eraser. M selects Rectangular Marquee. L selects Freehand Lasso. H selects Hand. Z selects Zoom. With Ctrl or Cmd, N opens New, O opens a file, S saves the project, Shift+S saves the project to a new file, Z undoes, Shift+Z redoes, A selects all, D deselects, Shift+I inverts the selection, 0 fits the document, and 1 shows actual size. While a text field is focused, these shortcuts leave the document and the tool unchanged. In the browser, Ctrl or Cmd with N, O, S, Z, A, D, I, 0, and 1 stays with the editor.

Undo does not give a new layer an id that an undone layer already used. Each new document starts a fresh id sequence. The documents already open keep theirs.

`lascaux-ui` defines the `Platform` trait for file access. The window asks the platform to open a PNG or a `.lascaux` file, to save a project, and to export a PNG. The desktop shell uses native file dialogs. A project save writes a temporary file in the destination directory and renames it into place. The browser shell opens files with a file input. When the browser offers a save picker, a finished write is a confirmed save. Otherwise the shell starts a download and leaves the document unsaved. Each request gets one `Reply`. A reply dropped without an answer counts as a cancel. The same trait stores the studio. The desktop shell writes an app-data directory. The browser shell writes IndexedDB. The studio crate does not see either one.

The project bytes are described in [docs/project-format.md](docs/project-format.md).

`cargo run -p lascaux` opens the window.

## CLI

`lascaux-cli` accepts these commands.

- `lascaux-cli resize INPUT --width W --height H [--format png|lascaux] -o OUTPUT`
- `lascaux-cli rotate INPUT --degrees D [--format png|lascaux] -o OUTPUT`
- `lascaux-cli blur INPUT --radius R [--format png|lascaux] -o OUTPUT`
- `lascaux-cli execute INPUT --command JSON [--format png|lascaux] -o OUTPUT`
- `lascaux-cli run WORKFLOW`
- `lascaux-cli layers INPUT [--command JSON]...`
- `lascaux-cli import-layer INPUT --image PNG --x X --y Y [--above ID] [--format png|lascaux] -o OUTPUT`
- `lascaux-cli generate INPUT --prompt TEXT [--reference] [--provider ID] [--model ID] [--format png|lascaux] -o OUTPUT`
- `lascaux-cli providers`

`INPUT` is a `.png` or a `.lascaux` file. A `.png` output is a flattened export. A `.lascaux` output keeps every layer. `--format png` or `--format lascaux` selects the output when the path has neither extension. When the path extension is `.png` or `.lascaux`, it has to match `--format`. `run` takes the format from the workflow `output` path.

`run` reads a workflow file like this.

```json
{
  "input": "in.png",
  "commands": [{ "type": "resize", "width": 1, "height": 1 }],
  "output": "out.png"
}
```

Paths in the file are opened as given. A relative path uses the working directory. The commands run in order on one session. A later command sees the earlier edit. The CLI writes the output only after every command succeeds. Success exits 0. A failure leaves that path absent, exits non-zero, and prints the reason on stderr.

`layers` prints the stack as JSON and writes no file. It reads a `.png` or a saved `.lascaux` project. Each object has `id`, `name`, `visible`, `opacity`, and `index`. Index 0 is the bottom layer. The same layer commands work in `execute` and in a workflow. `import-layer` reads a PNG and inserts it as one layer. A negative `--x` or `--y` clips the image to the canvas. `insert_raster_layer` works in `execute` and in a workflow. `generate` asks the selected provider for one PNG and inserts it as one layer above the top layer. Omitting `--provider` and `--model` uses the first built-in provider and its first model, which are OpenAI and `gpt-image-2.5-flare`. `--reference` sends the flattened input with the prompt when that model accepts a reference. The OpenAI model asks for a size with both sides multiples of 16, aspect from 1:3 through 3:1, neither side above 3840, and between 655360 and 8294400 pixels, matched to the canvas. Gemini asks for one inline PNG at its closest aspect ratio and a tier of 1K, 2K, or 4K. `--provider gemini` selects it, and omitting `--model` uses `gemini-nano-banana-3`. The returned image is resampled to the canvas and covers it. The command reads `OPENAI_API_KEY` for OpenAI and `GEMINI_API_KEY` for Gemini, and does not print the key. `providers` lists each provider, whether it can run, and each model's capabilities. Cancel does not stop a request the service has already accepted, and the service may still charge for it. A failure leaves the output path absent. PNG export still flattens visible layers. A later invocation can open the `.lascaux` file and keep editing those layers. Selection commands work in `execute` and in a workflow. They change later paint in that session and are not stored in the file.

## Crates

The workspace has seven crates.

- `lascaux-core` depends on no other workspace crate.
- `lascaux-engine` depends only on `lascaux-core`.
- `lascaux-generate` depends only on `lascaux-core`. It plans a generated layer and resolves a built-in provider and model. On native builds, the OpenAI provider calls the Images API and the Gemini provider calls the Interactions API. The WebAssembly build of this crate has no HTTP client.
- `lascaux-studio` depends only on `lascaux-engine`. It keeps one editing session per open document and the workspace those windows sit in. [docs/studio.md](docs/studio.md) and [docs/workspace.md](docs/workspace.md) describe which state belongs where. [docs/residency.md](docs/residency.md) describes the stored studio.
- `lascaux-ui` depends on `lascaux-engine`, `lascaux-studio`, and `lascaux-generate`. The window inserts the planned layer. It does not call a provider itself.
- `lascaux` depends on `lascaux-ui` and `lascaux-studio`. The native binary also depends on `lascaux-generate` and runs the selected provider on a background thread. The binary name is `lascaux`. This crate is the desktop and WebAssembly shell.
- `lascaux-cli` depends on `lascaux-engine` and `lascaux-generate`. The binary name is `lascaux-cli`.

## Check commands

Run each command from the repository root.

1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test --workspace`
4. `cargo check -p lascaux --target wasm32-unknown-unknown`

From `apps/lascaux`, run `trunk build`.
