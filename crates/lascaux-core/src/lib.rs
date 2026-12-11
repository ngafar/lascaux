//! Document model, image operations, and PNG bytes.

mod document;
mod paint;
mod png;
mod project;

pub use document::{
    Document, DocumentError, LayerId, Opacity, Rgba, gaussian_blur, resize, retained_pixel_bytes,
    rotate_clockwise,
};
pub use paint::{PaintError, Stroke, StrokeTool, paint_stroke};
pub use png::{PngError, document_from_png, png_bytes, png_preserves_layers};
pub use project::{ProjectError, document_from_project, project_bytes};
