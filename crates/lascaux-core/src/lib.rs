//! Document model and image operations.

mod document;

pub use document::{
    Document, DocumentError, LayerId, Opacity, Rgba, gaussian_blur, resize, rotate_clockwise,
};
