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
/// A generated image is resampled to the canvas. `(x, y)` is the top-left, and
/// `width` and `height` are the canvas size, so the layer covers it. A returned
/// aspect that differs from the canvas is stretched. Nothing is cropped.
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

/// Decodes provider PNG bytes and stretches them onto the canvas.
///
/// The image is placed at the top-left and covers the canvas. Sampling matches
/// document resize: output pixel `(x, y)` reads source
/// `(x * src_width / dst_width, y * src_height / dst_height)`, each product in
/// `u64`. A returned aspect that differs from the canvas is stretched to the
/// canvas. Nothing is cropped. The PNG must be 8-bit RGBA with a non-zero size
/// and at most 64_000_000 pixels. Width, height, and the pixel buffer have to
/// agree. Anything else is [`PlanError::MalformedImage`] and inserts nothing.
pub fn plan_raster(
    prompt: &str,
    png: &[u8],
    canvas_width: u32,
    canvas_height: u32,
) -> Result<PlannedRaster, PlanError> {
    let name = layer_name_from_prompt(prompt)?;
    if canvas_width == 0 || canvas_height == 0 {
        return Err(PlanError::MalformedImage);
    }
    let (src_width, src_height, pixels) = raster_from_png(png).map_err(malformed)?;
    let area = u64::from(src_width) * u64::from(src_height);
    let len = u64::try_from(pixels.len()).map_err(|_| PlanError::MalformedImage)?;
    if area != len || src_width == 0 || src_height == 0 {
        return Err(PlanError::MalformedImage);
    }
    let pixels = fit_pixels(&pixels, src_width, src_height, canvas_width, canvas_height);
    Ok(PlannedRaster {
        x: 0,
        y: 0,
        width: canvas_width,
        height: canvas_height,
        pixels,
        name,
    })
}

fn fit_pixels(
    src: &[lascaux_core::Rgba],
    src_width: u32,
    src_height: u32,
    dst_width: u32,
    dst_height: u32,
) -> Vec<[u8; 4]> {
    let mut dst = Vec::with_capacity(dst_width as usize * dst_height as usize);
    for y in 0..dst_height {
        let src_y = (u64::from(y) * u64::from(src_height) / u64::from(dst_height)) as u32;
        for x in 0..dst_width {
            let src_x = (u64::from(x) * u64::from(src_width) / u64::from(dst_width)) as u32;
            let pixel = src[(src_y as usize) * (src_width as usize) + src_x as usize];
            dst.push([pixel.r, pixel.g, pixel.b, pixel.a]);
        }
    }
    dst
}

fn malformed(_error: PngError) -> PlanError {
    PlanError::MalformedImage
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
        let planned = plan_raster("red circle", &png(2, 1, color), 2, 1).unwrap();
        assert_eq!(planned.x, 0);
        assert_eq!(planned.y, 0);
        assert_eq!(planned.width, 2);
        assert_eq!(planned.height, 1);
        assert_eq!(planned.pixels.len(), 2);
        assert_eq!(planned.pixels[0], [9, 8, 7, 255]);
        assert_eq!(planned.name, "red circle");
        assert_eq!(
            plan_raster("red circle", b"not a png", 2, 1),
            Err(PlanError::MalformedImage)
        );
        assert_eq!(
            plan_raster("  ", &png(1, 1, color), 1, 1),
            Err(PlanError::EmptyPrompt)
        );
    }

    #[test]
    fn a_returned_image_is_stretched_onto_the_canvas() {
        let mut document = Document::new(2, 1).unwrap();
        let id = document.layer_ids().next().unwrap();
        document
            .set_pixel(
                id,
                0,
                0,
                Rgba {
                    r: 1,
                    g: 0,
                    b: 0,
                    a: 255,
                },
            )
            .unwrap();
        document
            .set_pixel(
                id,
                1,
                0,
                Rgba {
                    r: 0,
                    g: 0,
                    b: 2,
                    a: 255,
                },
            )
            .unwrap();
        let planned = plan_raster("stretch", &png_bytes(&document).unwrap(), 4, 2).unwrap();
        assert_eq!((planned.x, planned.y), (0, 0));
        assert_eq!((planned.width, planned.height), (4, 2));
        assert_eq!(planned.pixels[0], [1, 0, 0, 255]);
        assert_eq!(planned.pixels[1], [1, 0, 0, 255]);
        assert_eq!(planned.pixels[2], [0, 0, 2, 255]);
        assert_eq!(planned.pixels[6], [0, 0, 2, 255]);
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
