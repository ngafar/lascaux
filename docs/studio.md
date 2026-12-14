# Studio runtime

`lascaux-studio` owns the open editing sessions. `lascaux-engine` still owns one document's pixels, selection, and history. The desktop and browser windows show one document at a time and keep the others open. A tab row switches among them. New and Open add a session. Close removes the session on screen. Each document keeps its own undo and its own zoom and pan.

A `DocumentId` is minted by one `Studio`, starting at 1. Close does not reuse it. The next open gets a new id. Layer ids and revisions start over in each session, so a cache key or a finished command names the document as well as the local value (`DocumentScope`). The canvas texture uses the document id and the revision for that reason.

Commands go to `Studio::execute` with the id captured when the work started. The active document is not read at completion. A save, export, import, or generation whose document has since been closed does not change the document now on screen.

## What owns which state

| State | Owner | Examples |
| --- | --- | --- |
| Document | `Session` inside `Studio` | pixels, layers, selection, undo, redo, revision |
| Document identity | `Studio` | `DocumentId`, tab order from `documents`, which id is active |
| View | one `Canvas` per open document | zoom, pan, the current tool, the on-screen texture. The canvas of a document that is not on screen is kept until that document is closed |
| App and UI | `LascauxApp` | menus, dialogs, status text, file name, saved revision, active layer, brush settings |
| Transient interaction | `LascauxApp` | a brush stroke or a marquee or lasso drag in progress. Switching documents or closing one cancels the gesture. A dialog stays with the document on screen, and a tab does not switch while it is open. A layer-name draft and an opacity drag stay with that document. A command is stored only when the gesture commits. |
| Platform request | the window's file task or generation record | open, save, export, import, and generate each store the `DocumentId` from the moment they start |

The studio crate does not depend on egui, a window, a browser, or file storage. The CLI still runs one `Session` and does not go through the studio.

## Later

A spatial workspace, saved studio layout, an object system, inspectors, scripting, and instruments are not part of this runtime. The tab row lists `Studio::documents`. Zoom and gestures stay out of the session.
