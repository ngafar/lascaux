# Engineering Principles

## Architecture

The editor is a headless Rust engine with interchangeable frontends.

- Desktop, browser, and CLI are first-class targets.
- All document-editing operations go through a typed, serializable command interface.
- Frontends do not implement image-processing or document-editing logic.
- The engine does not depend on a GUI framework.
- `lascaux-core` and `lascaux-engine` compile to native targets and WebAssembly.
- Platform-specific behavior stays at the application boundary.

## Implementation

- Prefer simple, idiomatic Rust.
- Use stable Rust and Edition 2024.
- Prefer concrete implementations over speculative abstractions.
- Use structured errors for recoverable failures.
- `unsafe_code` is forbidden by the workspace lint.
- Avoid unnecessary allocations and copies of image data.
- Do not add a dependency without a concrete requirement.
- Implement CPU reference algorithms before custom GPU acceleration.

## Testing

- Every editing command has headless tests.
- Equivalent operations behave consistently across frontends.
- Test invalid input and failure conditions.
- Native and WebAssembly builds stay functional.
- Run formatting, linting, tests, and the WebAssembly check before completing changes.

## Scope

- Build only what the current milestone requires.
- Do not implement plugin systems, distributed infrastructure, or generalized frameworks ahead of a concrete need.
- Do not duplicate editing logic across frontends.
- Document significant architectural decisions and their rationale.
- Prefer small, complete features over broad incomplete scaffolding.
