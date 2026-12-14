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

/// Size to request from `gpt-image-2.5-flare` for a canvas of `width` by `height`.
///
/// The service requires both sides to be multiples of 16, an aspect ratio from
/// 1:3 through 3:1, neither side above 3840, and a pixel count from 655_360
/// through 8_294_400. The canvas aspect is clamped into that ratio. Among the
/// sizes that follow it, this picks the closest aspect, then the area closest
/// to the canvas area after that area is clamped into the same pixel range.
/// A small canvas scales up. A large canvas scales down. The returned image is
/// resampled onto the canvas later, so this size is only the request.
pub fn output_size(width: u32, height: u32) -> (u32, u32) {
    let width = u64::from(width.max(1));
    let height = u64::from(height.max(1));
    let (ratio_w, ratio_h) = clamped_ratio(width, height);
    let target_area = width.saturating_mul(height).clamp(MIN_PIXELS, MAX_PIXELS);
    let mut best: Option<SizeChoice> = None;
    let mut edge = 16u64;
    while edge <= MAX_EDGE {
        for long_is_width in [true, false] {
            let (long_ratio, short_ratio) = if long_is_width {
                (ratio_w, ratio_h)
            } else {
                (ratio_h, ratio_w)
            };
            if long_ratio == 0 {
                continue;
            }
            let short = nearest_multiple_of_16(edge * short_ratio / long_ratio);
            let (sized_width, sized_height) = if long_is_width {
                (edge, short)
            } else {
                (short, edge)
            };
            if !flare_size(sized_width, sized_height) {
                continue;
            }
            if (sized_width >= sized_height) != (ratio_w >= ratio_h) && sized_width != sized_height
            {
                continue;
            }
            let aspect_error = (u128::from(sized_width) * u128::from(ratio_h))
                .abs_diff(u128::from(sized_height) * u128::from(ratio_w));
            let area = sized_width * sized_height;
            let choice = SizeChoice {
                width: sized_width,
                height: sized_height,
                aspect_error,
                area_error: area.abs_diff(target_area),
            };
            best = Some(match best {
                Some(current) if !choice.better_than(&current) => current,
                _ => choice,
            });
        }
        edge += 16;
    }
    let best = best.expect("gpt-image-2.5-flare has a legal size");
    (best.width as u32, best.height as u32)
}

const MIN_PIXELS: u64 = 655_360;
const MAX_PIXELS: u64 = 8_294_400;
const MAX_EDGE: u64 = 3840;

struct SizeChoice {
    width: u64,
    height: u64,
    aspect_error: u128,
    area_error: u64,
}

impl SizeChoice {
    fn better_than(&self, other: &Self) -> bool {
        (
            self.aspect_error,
            self.area_error,
            self.width * self.height,
            self.width,
        ) < (
            other.aspect_error,
            other.area_error,
            other.width * other.height,
            other.width,
        )
    }
}

fn clamped_ratio(width: u64, height: u64) -> (u64, u64) {
    if width > height.saturating_mul(3) {
        (height.saturating_mul(3), height)
    } else if height > width.saturating_mul(3) {
        (width, width.saturating_mul(3))
    } else {
        (width, height)
    }
}

fn nearest_multiple_of_16(value: u64) -> u64 {
    (value.saturating_add(8) / 16 * 16).clamp(16, MAX_EDGE)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn flare_size_ok(width: u32, height: u32) -> bool {
    flare_size(u64::from(width), u64::from(height))
}

fn flare_size(width: u64, height: u64) -> bool {
    width > 0
        && height > 0
        && width.is_multiple_of(16)
        && height.is_multiple_of(16)
        && width <= MAX_EDGE
        && height <= MAX_EDGE
        && width <= height.saturating_mul(3)
        && height <= width.saturating_mul(3)
        && {
            let area = width.saturating_mul(height);
            (MIN_PIXELS..=MAX_PIXELS).contains(&area)
        }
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
    fn output_size_matches_flare_limits() {
        assert_eq!(output_size(4, 4), (816, 816));
        assert_eq!(output_size(704, 704), (816, 816));
        assert_eq!(output_size(1024, 1024), (1024, 1024));
        assert_eq!(output_size(4000, 4000), (2880, 2880));
        assert_eq!(output_size(2000, 1000), (1984, 992));
        assert_eq!(output_size(1000, 2000), (992, 1984));
        assert_eq!(output_size(1024, 512), (1152, 576));
        assert_eq!(output_size(100, 3000), (480, 1440));
        assert_eq!(output_size(3000, 100), (1440, 480));
        for (width, height) in [
            (1, 1),
            (4, 4),
            (704, 704),
            (816, 816),
            (1024, 1024),
            (1024, 512),
            (2000, 1000),
            (1000, 2000),
            (100, 3000),
            (3000, 100),
            (4000, 4000),
            (640, 480),
            (8000, 100),
            (100, 8000),
        ] {
            let (sized_width, sized_height) = output_size(width, height);
            assert!(
                flare_size(u64::from(sized_width), u64::from(sized_height)),
                "{width}x{height} -> {sized_width}x{sized_height}"
            );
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
