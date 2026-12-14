# Studio runtime

`lascaux-studio` owns the open editing sessions. `lascaux-engine` still owns one document's pixels, selection, and history. The desktop and browser windows edit one document. New and Open close that session and open another, which is the same replacement the window did before. The studio can also hold several sessions at once. The window does not draw tabs for them.

A `DocumentId` is minted by one `Studio`, starting at 1. Close does not reuse it. The next open gets a new id. Layer ids and revisions start over in each session, so a cache key or a finished command names the document as well as the local value (`DocumentScope`). The canvas texture uses the document id and the revision for that reason.

Commands go to `Studio::execute` with the id captured when the work started. The active document is not read at completion. A save, export, import, or generation whose document has since been closed does not change the document now on screen.

## What owns which state

| State | Owner | Examples |
| --- | --- | --- |
| Document | `Session` inside `Studio` | pixels, layers, selection, undo, redo, revision |
| Document identity | `Studio` | `DocumentId`, tab order from `documents`, which id is active |
| View | `Canvas` in `lascaux-ui` | zoom, pan, the current tool, the on-screen texture |
| App and UI | `LascauxApp` | menus, dialogs, status text, file name, saved revision, active layer, brush settings |
| Transient interaction | `LascauxApp` | a brush stroke, a marquee or lasso drag, a layer-name draft, an opacity drag. These are dropped when the window installs a different document. A command is stored only when the gesture commits. |
| Platform request | the window's file task or generation record | open, save, export, import, and generate each store the `DocumentId` from the moment they start |

The studio crate does not depend on egui, a window, a browser, or file storage. The CLI still runs one `Session` and does not go through the studio.

## Later

A spatial workspace, saved studio layout, an object system, inspectors, scripting, and instruments are not part of this runtime. A tab strip can list `Studio::documents` without putting zoom or gestures into the session.
