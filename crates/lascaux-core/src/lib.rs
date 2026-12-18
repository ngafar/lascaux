//! Document model, image operations, and PNG bytes.

mod document;
mod operations;
mod paint;
mod png;
mod project;
mod selection;

#[cfg(test)]
mod preview_bench;

pub use document::{
    Document, DocumentError, LayerId, MAX_PIXELS, Opacity, Rgba, SharedLayer, retained_pixel_bytes,
};
pub use operations::{gaussian_blur, resize, rotate_clockwise};
pub use paint::{
    PaintError, PreviewPatch, Stroke, StrokePreview, StrokeStyle, StrokeTool, paint_stroke,
};
pub use png::{PngError, document_from_png, png_bytes, png_preserves_layers, raster_from_png};
pub use project::{ProjectError, document_from_project, project_bytes};
pub use selection::{
    CoverageMask, Selection, SelectionError, SelectionMode, combine, full, invert, polygon,
    rectangle, retained_mask_bytes,
};
