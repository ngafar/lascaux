# Workspace

The workspace is a bounded desktop. Each thing on it is a window: the toolbar, the tool options, the layers panel, and one view of each open painting. The windows overlap. The one under the pointer is the one on top. The frames are stored with the studio and are not a docking system. [Studio runtime](studio.md) still owns the sessions. [Studio residency](residency.md) says what is stored.

## What owns which state

| State | Owner | Examples |
| --- | --- | --- |
| Document | `Session` inside `Studio` | pixels, layers, selection, undo, redo, revision |
| Document identity | `Studio` | `DocumentId`. A file does not store it |
| World | `World` in `lascaux-studio` | frame, stack order, visibility, focus, which object owns the pointer. No egui types and no GPU handles |
| View | `ViewId` in the world, zoom and pan on a `Canvas` | one view per painting for now. The ids are a separate sequence from `DocumentId`, so a later step can open a second view |
| Document chrome | one context per open document | file name, saved revision, status, active layer, drafts |
| Shared tools | `LascauxApp` | the current tool, the brush, the selection mode. They do not move when the focused painting changes |
| Transient gesture | `World` plus `LascauxApp` | a title drag, an edge drag, or a stroke, pan, or selection. The world remembers which window owns it until the pointer comes up |
| Transient GPU | the focused and other visible `Canvas` values | the texture, the checkerboard, and the selection outline. A hidden or fully off-screen view drops them. An unchanged revision is not uploaded again |
| Generation preview | `LascauxApp` | the raster, the target document and layer, the prompt, the provider and model, visibility, opacity, and the coverage captured with the request. It is drawn only on that document, and it is not a layer until Apply |

`World` can hold two views of one document. The window does not open the second one.

## Gestures

Dragging a title moves that window. Dragging an edge resizes the window. Dragging inside the painting pans, zooms, or paints, and the frame stays where it is. Image → Resize changes the pixels and does not move the window. Those four operations do not call each other.

The window's close control closes the view. The document, its undo, and its file stay open. File → Close closes the document and removes its views. It asks first when that document has unsaved edits. Resize, Blur, and that close prompt remember the `DocumentId` from when they opened. While one of those dialogs is open, the workspace does not move, resize, hide, or change focus. The Window menu lists every open document and can show a view again.

A click on the menu bar, a popup, or another egui window (the Generate panel, the color picker) is not a click on the workspace. The world does not raise or focus the painting underneath. A view that is only being drawn does not cancel a stroke or a selection owned by another view.

Each window is clipped to the workspace, and its contents are clipped again to the window body. That clip only hides paint and input. The layout rectangle stays the window's own body, so a frame that hangs past the edge does not refit, recenter, or rescale the painting, and it does not cover the menu or take clicks that belong to it.

A hidden tool window comes back with Restore Tools. Reset Layout puts every remaining window back on the default arrangement. Focus Artwork brings the focused painting's title back onto the workspace. Maximize Artwork fills the workspace, and a second time restores the previous frame. After the workspace itself gets smaller, a title that would be left outside is moved back in.

Layers show the focused painting. Toolbar and brush settings do not. A command still carries the `DocumentId` captured when it started, so a save or a generation that finishes later does not follow whichever painting is in front at that moment. A preview is drawn only on the document it targeted. Switching away hides it, and switching back shows it. Closing that document releases it.

The world is plain data: ids, rectangles, and enums. The studio snapshot stores that data. A gesture in progress is not stored.
