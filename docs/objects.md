# Objects

A studio object has an identity, a type, a name, properties, and capabilities. The catalog lives in `lascaux-studio` and does not draw. The window turns a capability into a menu item or an inspector control. [Studio runtime](studio.md) still owns the sessions. [Workspace](workspace.md) still owns the frames. [Studio residency](residency.md) stores the catalog with the studio.

There are two types. Artwork and Brush. A later step can add more. This step does not add user-defined types, a plugin host, or a class system.

## Artwork

An artwork object names one open document. The session is the pixels, the size, the layers, and the history. The object does not keep a second copy. Inspect reads the width, the height, and the layer names from that session. Image → Resize changes those values. The inspector cannot write them.

The object's name is the name in the title and the inspector. Rename changes that name and the label used for the unsaved prompt. It does not change the project path or the export name. Duplicate opens a new session on a copy of the current pixels, with empty undo, and does not give the copy the source file. Delete closes that document and its views. Show opens the view again after Close View. Close View removes the window and leaves the document open.

## Brush

Object → New Brush from Current stores the size, color, and opacity the tool is using. The stored brush is a separate value. Changing the tool options does not change it. Editing the brush in the inspector does. Activate copies the stored size, color, and opacity onto the tool and leaves the stored brush as it was. Duplicate makes another brush. Delete removes the brush and does not change the tool.

## Capabilities

Each object lists the operations it supports. The context menu on an artwork title, the menu on a row in the inspector, and the buttons in the inspector use that list.

| Capability | Artwork | Brush |
| --- | --- | --- |
| Inspect | yes | yes |
| Rename | yes | yes |
| Duplicate | yes | yes |
| Show | when the view is closed | no |
| Close View | when the view is open | no |
| Activate | no | yes |
| Delete | yes | yes |

An operation that is not in the list is refused. Show and Close View swap as the view opens and closes.

## Inspector

The inspector is a workspace window. It can be moved and resized. That frame is world state. Moving it, or moving an artwork window, does not change the object's name or properties. Reset Layout and Restore Tools put the inspector back with the other tool windows.

The inspector lists every object. It shows the identity, the type, and the name, then the read-only properties and the editable ones. A name, a size, an opacity, or a color is written through the catalog, which rejects an empty name and a size or opacity outside the range the studio already accepts for a brush. The Window menu lists artwork whose view is closed so it can be shown again.

## What is stored

The studio snapshot stores each object's identity, type, name, and, for a brush, its settings. An artwork also stores the document it names and the view that shows it, or no view when that window is closed. Objects are restored before those view associations are checked. A version 1 snapshot has no object list. Reading one creates an artwork for each open document and points it at that document's view. The file still starts with `LASCSTU1`. New snapshots use manifest version 2. A newer version is left in place.

The inspector's selection is not stored. After a restore, the inspector shows the artwork in front when there is one.
