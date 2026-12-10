# Lascaux

Lascaux is a raster image editor. The editing engine is a library. The desktop, the browser, and the CLI are clients of the editing engine.

`lascaux-core` resizes, rotates, and blurs a document. It opens a document from PNG bytes and exports a document to PNG bytes. `lascaux-engine` runs resize, rotate, and blur as commands and can undo and redo them. The CLI and the window are still not implemented.

## Crates

The workspace has five crates.

- `lascaux-core` depends on no other crate.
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
