//! Pure planning for one generated image. No network.

use lascaux_core::{LayerId, PngError, raster_from_png};

/// Identity of the open document for one generation.
///
/// Edits keep the epoch. Replacing the document mints a new one, so a finished
/// request cannot land on a document the user has since closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocumentEpoch(u64);

impl DocumentEpoch {
    pub fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub fn raw(self) -> u64 {
        self.0
    }
}

/// Why a finished image is not inserted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// The user cancelled, or the provider stopped because cancellation was set.
    Cancelled,
    /// The document that started the request is no longer the open document.
    StaleDocument,
    /// The layer the image was meant to sit above is gone.
    MissingLayer,
}

/// The open document still has the layer this request targeted.
pub fn target_still_valid(
    captured: DocumentEpoch,
    current: DocumentEpoch,
    above: LayerId,
    layers: impl IntoIterator<Item = LayerId>,
) -> Result<(), SkipReason> {
    if captured != current {
        return Err(SkipReason::StaleDocument);
    }
    if layers.into_iter().any(|id| id == above) {
        Ok(())
    } else {
        Err(SkipReason::MissingLayer)
    }
}

/// Failure while turning provider bytes into one layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    #[error("enter a prompt")]
    EmptyPrompt,
    #[error("the image service returned a file that is not a usable image")]
    MalformedImage,
}

/// One raster ready for `InsertRasterLayer`.
///
/// `(x, y)` is the document position of source pixel `(0, 0)`. A generated
/// image whose size is not the canvas size is placed at the top-left. Pixels
/// that fall outside the canvas are dropped by the insert. The image is not
/// resampled to the canvas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedRaster {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[u8; 4]>,
    pub name: String,
}

/// Layer name from a prompt: collapsed whitespace, at most 48 characters.
pub fn layer_name_from_prompt(prompt: &str) -> Result<String, PlanError> {
    let collapsed = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return Err(PlanError::EmptyPrompt);
    }
    Ok(collapsed.chars().take(48).collect())
}

/// Decodes provider PNG bytes into a top-left layer.
///
/// The PNG must be 8-bit RGBA with a non-zero size and at most 64_000_000 pixels.
/// Width, height, and the pixel buffer have to agree. Anything else is
/// [`PlanError::MalformedImage`] and inserts nothing.
pub fn plan_raster(prompt: &str, png: &[u8]) -> Result<PlannedRaster, PlanError> {
    let name = layer_name_from_prompt(prompt)?;
    let (width, height, pixels) = raster_from_png(png).map_err(malformed)?;
    let area = u64::from(width) * u64::from(height);
    let len = u64::try_from(pixels.len()).map_err(|_| PlanError::MalformedImage)?;
    if area != len || width == 0 || height == 0 {
        return Err(PlanError::MalformedImage);
    }
    Ok(PlannedRaster {
        x: 0,
        y: 0,
        width,
        height,
        pixels: pixels
            .into_iter()
            .map(|pixel| [pixel.r, pixel.g, pixel.b, pixel.a])
            .collect(),
        name,
    })
}

fn malformed(_error: PngError) -> PlanError {
    PlanError::MalformedImage
}

/// Size to request from the provider for a canvas of `width` by `height`.
///
/// The long side is scaled into 256..=1024. Both sides are multiples of 16,
/// and the aspect ratio is at most 3:1. The service size and the canvas size
/// are allowed to differ. Placement stays the top-left of the canvas.
pub fn output_size(width: u32, height: u32) -> (u32, u32) {
    let width = u64::from(width.max(1));
    let height = u64::from(height.max(1));
    let long = width.max(height);
    let target = long.clamp(256, 1024);
    let mut sized_width = snap16(width * target / long);
    let mut sized_height = snap16(height * target / long);
    if sized_width > sized_height * 3 {
        sized_width = snap16(sized_height * 3);
    }
    if sized_height > sized_width * 3 {
        sized_height = snap16(sized_width * 3);
    }
    (sized_width as u32, sized_height as u32)
}

fn snap16(value: u64) -> u64 {
    let step = 16u64;
    let rem = value % step;
    let snapped = if rem == 0 {
        value
    } else if rem * 2 >= step {
        value - rem + step
    } else {
        value - rem
    };
    snapped.clamp(256, 1024)
}

#[cfg(test)]
mod tests {
    use lascaux_core::{Document, LayerId, Rgba, png_bytes};

    use super::*;

    fn png(width: u32, height: u32, pixel: Rgba) -> Vec<u8> {
        let mut document = Document::new(width, height).unwrap();
        let id = document.layer_ids().next().unwrap();
        for y in 0..height {
            for x in 0..width {
                document.set_pixel(id, x, y, pixel).unwrap();
            }
        }
        png_bytes(&document).unwrap()
    }

    #[test]
    fn a_prompt_becomes_a_short_layer_name() {
        assert_eq!(
            layer_name_from_prompt("  red   circle ").unwrap(),
            "red circle"
        );
        let long = "a".repeat(80);
        assert_eq!(layer_name_from_prompt(&long).unwrap().chars().count(), 48);
        assert_eq!(layer_name_from_prompt("   "), Err(PlanError::EmptyPrompt));
    }

    #[test]
    fn a_png_plans_a_top_left_layer_and_garbage_does_not() {
        let color = Rgba {
            r: 9,
            g: 8,
            b: 7,
            a: 255,
        };
        let planned = plan_raster("red circle", &png(2, 1, color)).unwrap();
        assert_eq!(planned.x, 0);
        assert_eq!(planned.y, 0);
        assert_eq!(planned.width, 2);
        assert_eq!(planned.height, 1);
        assert_eq!(planned.pixels.len(), 2);
        assert_eq!(planned.pixels[0], [9, 8, 7, 255]);
        assert_eq!(planned.name, "red circle");
        assert_eq!(
            plan_raster("red circle", b"not a png"),
            Err(PlanError::MalformedImage)
        );
        assert_eq!(
            plan_raster("  ", &png(1, 1, color)),
            Err(PlanError::EmptyPrompt)
        );
    }

    #[test]
    fn output_size_stays_inside_the_service_limits() {
        assert_eq!(output_size(4, 4), (256, 256));
        assert_eq!(output_size(2000, 1000), (1024, 512));
        assert_eq!(output_size(100, 3000), (256, 768));
        for (width, height) in [(4, 4), (2000, 1000), (100, 3000), (640, 480)] {
            let (w, h) = output_size(width, height);
            assert_eq!(w % 16, 0);
            assert_eq!(h % 16, 0);
            assert!((256..=1024).contains(&w));
            assert!((256..=1024).contains(&h));
            assert!(u32::max(w, h) <= u32::min(w, h) * 3);
        }
    }

    #[test]
    fn a_replaced_document_or_a_deleted_layer_is_stale() {
        let epoch = DocumentEpoch::new(1);
        let above = LayerId::from_raw(3);
        let layers = [LayerId::from_raw(2), above];
        assert_eq!(target_still_valid(epoch, epoch, above, layers), Ok(()));
        assert_eq!(
            target_still_valid(epoch, DocumentEpoch::new(2), above, layers),
            Err(SkipReason::StaleDocument)
        );
        assert_eq!(
            target_still_valid(epoch, epoch, above, [LayerId::from_raw(2)]),
            Err(SkipReason::MissingLayer)
        );
    }
}
