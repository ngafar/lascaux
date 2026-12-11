//! Document model, image operations, and PNG bytes.

mod document;
mod paint;
mod png;
mod project;
mod selection;

pub use document::{
    Document, DocumentError, LayerId, Opacity, Rgba, gaussian_blur, resize, retained_pixel_bytes,
    rotate_clockwise,
};
pub use paint::{PaintError, Stroke, StrokeTool, paint_stroke};
pub use png::{PngError, document_from_png, png_bytes, png_preserves_layers, raster_from_png};
pub use project::{ProjectError, document_from_project, project_bytes};
pub use selection::{
    CoverageMask, Selection, SelectionError, SelectionMode, combine, full, invert, polygon,
    rectangle, retained_mask_bytes,
};
