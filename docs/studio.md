# Studio runtime

`lascaux-studio` owns the open editing sessions and the workspace that places them. `lascaux-engine` still owns one document's pixels, selection, and history. Each open painting has its own window. New and Open add a session and a view. File → Close removes the session. Closing a view removes only that window. Each document keeps its own undo, and each view keeps its own zoom and pan. The windows are described in [docs/workspace.md](workspace.md).

A `DocumentId` is minted by one `Studio`, starting at 1. Close does not reuse it. The next open gets a new id. Layer ids and revisions start over in each session, so a cache key or a finished command names the document as well as the local value (`DocumentScope`). The canvas texture uses the document id and the revision for that reason. A `.lascaux` file does not store the id. The studio snapshot does: open ids and the next id the studio would mint, so a restored id is not minted again. [Studio residency](residency.md) describes that snapshot.

Commands go to `Studio::execute` with the id captured when the work started. The active document is not read at completion. A save, export, import, or generation whose document has since been closed does not change the document now on screen.

The native path and the browser writable handle are stored per document. Save writes the bytes of the document that started the save into that document's destination. Switching documents does not change another document's path or handle.

Every open document has the same context: file name, saved revision, status, active layer, and the drafts for that layer. The window keeps one view per document and remembers which view is focused. A view that is hidden or fully outside the workspace drops its texture, checkerboard, and selection outline. A visible view keeps them, and does not upload the texture again until the revision changes. Zoom and pan stay. The tool, the brush, and the selection mode belong to the window. Opening or focusing a document does not change them.

The open sessions share one history budget, the same 512 MiB a single session uses on its own. Each document's limit is that budget divided by the number of open documents. Opening another document shrinks the sessions already open, and history that no longer fits is dropped. Closing a document gives the remaining sessions a larger share. A new edit trims the same way. Undo and redo do not. Restoring a smaller document can leave a larger redo above that share until the next edit or the next time the share changes. The CLI still uses one session and the full budget.

Closing the last document leaves the workspace without a painting. New and Open still work. A message that does not belong to a document, such as a failed open, is kept on the window. Resize, blur, save, and the other document commands do nothing until a painting is in front.

A save copies its destination when the request starts. Closing that document does not retarget the write. A save that finishes after the document has closed does not put the path or handle back. Every document is registered when it is created, including a browser project that does not yet have a writable handle, so the first successful save can be reused. The desktop and browser shells restore the stored studio instead of creating a document on launch. [Studio residency](residency.md) separates that store from the project file.

## What owns which state

| State | Owner | Examples |
| --- | --- | --- |
| Document | `Session` inside `Studio` | pixels, layers, selection, undo, redo, revision |
| Document identity | `Studio` | `DocumentId`, open order from `documents` |
| World | `World` | frames, stack order, visibility, focus, gesture ownership. See [docs/workspace.md](workspace.md) |
| View | one `Canvas` per `ViewId` | zoom, pan, and the texture while that view is visible. A hidden view keeps zoom and pan and releases its texture |
| Document chrome | one context per open document, in the window | file name, saved revision, status, active layer, layer-name draft, opacity draft. The same fields whether that document is focused |
| App and UI | `LascauxApp` | menus, dialogs, the focused document, the current tool, brush settings, selection mode |
| Transient interaction | `World` and `LascauxApp` | a window drag, or a brush stroke or a marquee or lasso drag. Focusing another painting or closing a view cancels the stroke. A dialog stays with the document in front, and a window does not take focus while it is open. A command is stored only when the gesture commits. |
| Platform request | the window's file task or generation record, and one destination per document | open, save, export, import, and generate each store the `DocumentId` from the moment they start. The native path and the browser file handle are kept for that id |

The studio crate does not depend on egui, a window, a browser, or file storage. The CLI still runs one `Session` and does not go through the studio.

An image that has been generated and not applied is a preview on the window. The session does not hold it, so save, export, and the studio snapshot leave it out. Coverage captured when the request started is applied once to that preview. The panel classifies the live mask once per allocation, and it warns that the selection is empty only while no request or preview is open. Apply as Layer inserts the masked raster and leaves the current selection in place.

## Later

The open studio is stored by the shell, as [studio residency](residency.md) describes. An object system, inspectors, scripting, and instruments are not part of this runtime. `Studio::documents` is the open order. Zoom and pan stay on the view, outside the session. The world model is plain data, and the snapshot stores those frames without egui types or GPU handles.
