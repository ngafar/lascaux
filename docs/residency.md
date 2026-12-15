# Studio residency

The studio is the set of open paintings and the workspace around them. A `.lascaux` file is one painting. Saving a project writes that file. It does not write the studio, and storing the studio does not clear a document's `*`.

[Project bytes](project-format.md) hold layers, pixels, and names for one document. They do not hold the document id, the undo stack, the other open paintings, or the window frames. [Studio runtime](studio.md) owns the sessions. [Workspace](workspace.md) owns the frames. [Objects](objects.md) name the paintings and the brushes.

## What is stored

The snapshot manifest is version 2. The bytes still start with `LASCSTU1`. A version 1 manifest is read and given an artwork object for each open document. A JSON manifest names content-addressed blobs. The same pixel buffer or selection mask is stored once.

The manifest keeps:

- open documents, their ids, and the next id the studio would mint
- each session, including undo and redo, within the shared history budget
- file name, export name, project name, saved revision, and active layer
- the external file, as a path or as a browser handle kept beside the snapshot
- frames, stack order, visibility, and focus, including the inspector
- each view's zoom and pan
- the shared tool, brush, and selection mode
- studio objects and which view shows each artwork, as [objects](objects.md) describes

A restored session keeps redo that sits above the current history share until the next edit. `Session::restore` does not trim.

These are not stored: GPU textures, egui widgets, a gesture still in progress, open dialogs, file-dialog replies, generation requests, and status text. A restored world has no gesture. Textures upload again from the documents.

## Where it is stored

`lascaux-studio` packs and restores the snapshot. It does not choose a directory or a database. The shell does.

The desktop shell writes `manifest.json` and one file per blob. `LASCAUX_STUDIO_DIR` overrides the directory. Otherwise it is `%APPDATA%\lascaux\studio` on Windows, `~/Library/Application Support/lascaux/studio` on macOS, and `$XDG_DATA_HOME/lascaux/studio` or `~/.local/share/lascaux/studio` elsewhere.

A write lands in `manifest.json.next`. The current manifest moves to `manifest.json.bak` only when its pixels still match that manifest, and then the new manifest takes its place. A garbage or incomplete current file is removed and the backup is left alone. An empty write is refused. A manifest whose version is not 1 is left in place and is not replaced from the backup. If the current checkpoint is missing a blob, or a blob's bytes do not match its name, the next launch reads the backup instead. Blob cleanup runs under the same lock as the commit, and a lock file keeps another process from deleting blobs during that write. Blobs already on disk are not rewritten when a later save sends no new bytes. Names, the saved revision, and the active layer are written on every save, including when the pixels are reused. A window move stores the manifest and does not store the paintings again. An older save cannot replace a newer one. The generation is stored in the checkpoint, and a new launch continues from that generation. A rejected older write is not treated as a successful store. One process holds the studio directory. A second window can read it and does not write over it. A second browser tab does the same, using the browser's exclusive lock.

A release build packed two 4096×4096 paintings, one of them with a stroke, in 366 ms and restored them in 161 ms. Packing again after a rename reused the stored pixels and finished in 10 µs. Renames and window moves stay cheap. On the desktop, packing changed artwork runs on a background thread, so the window can keep drawing while those pixels are hashed. The browser page has one thread, so that pack still runs there. A window that does not hold the studio lock never writes, including after it restores a backup.

The browser shell uses the IndexedDB database `lascaux-studio`, not `localStorage`. One transaction writes the manifest, the blobs, and the file handles, and drops blobs that neither checkpoint names. Handles belong to the checkpoint that stored them. Recovering the previous checkpoint does not reuse the newer handles. Handles are not part of a portable backup. The browser cannot finish that transaction from the close event, so a studio that is still being stored warns before the tab closes.

## When it is stored

The desktop and the browser start from the stored studio. A first launch, or a stored studio with no paintings, opens an empty workspace. New and Open add documents. A shell that does not store a studio, including the window tests, still opens one small document.

Edits, frames, zoom, pan, and tool changes are stored together after a short wait. One write runs at a time. An older write cannot mark a newer studio as stored. A failure is shown on the status line and the previous studio file stays.

Closing the desktop window stores first. A stored studio closes even when a painting is still unsaved against its `.lascaux` file. That `*` comes back with the studio. If the store fails, the window stays open and asks before quitting. Closing a view still leaves the document open. File → Close still asks when that document is unsaved.

A missing external path stays on the document. The painting remains, and the status line says the file is missing.

File → Backup Studio writes a portable `.lascaux-studio` file and does not change the live studio. File → Restore Studio asks before replacing the open studio. The current studio is stored first. A bad file leaves the open studio where it was. The backup does not gain permission to overwrite the files named in it; Save asks for a destination. Replacing the studio cancels a generation that was still in flight and drops the previous studio's file destinations. The next successful store moves the previous manifest aside.
