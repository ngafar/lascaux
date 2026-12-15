//! Pure planning for one generated image. No network.

use lascaux_core::{CoverageMask, LayerId, PngError, Selection, raster_from_png};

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

/// How much of the canvas a generation may change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenerationScope {
    /// No active selection, or a mask that covers every pixel.
    EntireCanvas,
    /// An active mask that leaves at least one pixel below full coverage.
    CurrentSelection,
}

impl GenerationScope {
    /// Panel text for this scope.
    pub fn label(self) -> &'static str {
        match self {
            Self::EntireCanvas => "Entire canvas",
            Self::CurrentSelection => "Current selection",
        }
    }
}

/// Coverage captured with one generation request.
///
/// `mask` is absent when every pixel is fully covered. When it is present, it
/// shares its sample allocation with the selection it was captured from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedCoverage {
    pub scope: GenerationScope,
    pub mask: Option<CoverageMask>,
}

/// The active selection does not cover any pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CaptureError {
    #[error("the selection is empty")]
    EmptySelection,
}

/// Captures the selection that will limit one generation.
///
/// [`Selection::Inactive`] and a mask of all 255 cover the whole canvas and
/// keep no mask. A mask of all 0 is [`CaptureError::EmptySelection`]. Any other
/// active mask is cloned by its shared allocation, so later selection edits do
/// not change the captured samples.
pub fn capture_coverage(selection: &Selection) -> Result<CapturedCoverage, CaptureError> {
    let Selection::Active(mask) = selection else {
        return Ok(CapturedCoverage {
            scope: GenerationScope::EntireCanvas,
            mask: None,
        });
    };
    match coverage_extent(mask.samples()) {
        CoverageExtent::Empty => Err(CaptureError::EmptySelection),
        CoverageExtent::Full => Ok(CapturedCoverage {
            scope: GenerationScope::EntireCanvas,
            mask: None,
        }),
        CoverageExtent::Partial => Ok(CapturedCoverage {
            scope: GenerationScope::CurrentSelection,
            mask: Some(mask.clone()),
        }),
    }
}

/// Label and emptiness of the selection the artist sees, from one scan.
///
/// An empty active selection still reads as the current selection. `empty` is
/// what disables Generate. Inactive and a mask of all 255 are the whole canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveCoverage {
    pub label: &'static str,
    pub empty: bool,
}

/// Classifies `selection` in one pass over its samples.
pub fn live_coverage(selection: &Selection) -> LiveCoverage {
    match selection {
        Selection::Inactive => LiveCoverage {
            label: GenerationScope::EntireCanvas.label(),
            empty: false,
        },
        Selection::Active(mask) => match coverage_extent(mask.samples()) {
            CoverageExtent::Full => LiveCoverage {
                label: GenerationScope::EntireCanvas.label(),
                empty: false,
            },
            CoverageExtent::Empty => LiveCoverage {
                label: GenerationScope::CurrentSelection.label(),
                empty: true,
            },
            CoverageExtent::Partial => LiveCoverage {
                label: GenerationScope::CurrentSelection.label(),
                empty: false,
            },
        },
    }
}

/// Scope label for the selection the artist sees before a request starts.
///
/// An empty active selection still reads as the current selection. The panel
/// uses that to explain why Generate is disabled.
pub fn scope_label_for(selection: &Selection) -> &'static str {
    live_coverage(selection).label
}

/// An active mask whose samples are all 0. Inactive is not empty.
pub fn active_selection_is_empty(selection: &Selection) -> bool {
    live_coverage(selection).empty
}

/// Scales each generated alpha by 8-bit coverage, once.
///
/// `output_alpha = (generated_alpha * coverage + 127) / 255`, computed in
/// `u32` so the product cannot overflow. Coverage 0 stores alpha 0. Coverage
/// 255 stores the generated alpha, including 0. Red, green, and blue stay as
/// the provider returned them. `width` and `height` are the canvas the pixels
/// already cover. A mask of a different size is [`PlanError::MalformedImage`]
/// and leaves `pixels` unchanged.
pub fn apply_coverage(
    pixels: &mut [[u8; 4]],
    width: u32,
    height: u32,
    mask: &CoverageMask,
) -> Result<(), PlanError> {
    if mask.width() != width || mask.height() != height || pixels.len() != mask.samples().len() {
        return Err(PlanError::MalformedImage);
    }
    for (pixel, coverage) in pixels.iter_mut().zip(mask.samples()) {
        let alpha = (u32::from(pixel[3]) * u32::from(*coverage) + 127) / 255;
        pixel[3] = u8::try_from(alpha).expect("coverage-scaled alpha fits in one byte");
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CoverageExtent {
    Empty,
    Full,
    Partial,
}

fn coverage_extent(samples: &[u8]) -> CoverageExtent {
    let mut saw_zero = false;
    let mut saw_full = false;
    for sample in samples {
        match *sample {
            0 => saw_zero = true,
            255 => saw_full = true,
            _ => return CoverageExtent::Partial,
        }
        if saw_zero && saw_full {
            return CoverageExtent::Partial;
        }
    }
    if saw_full {
        CoverageExtent::Full
    } else {
        CoverageExtent::Empty
    }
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
    use lascaux_core::{CoverageMask, Document, LayerId, Rgba, Selection, png_bytes};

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

    #[test]
    fn coverage_capture_shares_a_partial_mask_and_drops_a_full_one() {
        use lascaux_core::{full, invert, polygon, rectangle};

        assert_eq!(
            capture_coverage(&Selection::Inactive).unwrap().scope,
            GenerationScope::EntireCanvas
        );
        assert!(
            capture_coverage(&Selection::Inactive)
                .unwrap()
                .mask
                .is_none()
        );
        assert_eq!(scope_label_for(&Selection::Inactive), "Entire canvas");
        assert!(!active_selection_is_empty(&Selection::Inactive));

        let all = full(2, 2);
        let selected = Selection::Active(all.clone());
        let captured = capture_coverage(&selected).unwrap();
        assert_eq!(captured.scope, GenerationScope::EntireCanvas);
        assert!(captured.mask.is_none());
        assert_eq!(scope_label_for(&selected), "Entire canvas");

        let rect = rectangle(4, 3, 1, 1, 2, 1).unwrap();
        let selected = Selection::Active(rect.clone());
        let captured = capture_coverage(&selected).unwrap();
        assert_eq!(captured.scope, GenerationScope::CurrentSelection);
        assert_eq!(scope_label_for(&selected), "Current selection");
        let kept = captured.mask.expect("a partial mask is kept");
        assert!(kept.shares_allocation(&rect));
        assert_eq!(kept.coverage(1, 1), 255);
        assert_eq!(kept.coverage(0, 0), 0);

        let lasso = polygon(3, 3, &[[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]]).unwrap();
        let selected = Selection::Active(lasso.clone());
        let captured = capture_coverage(&selected).unwrap();
        assert!(
            captured
                .mask
                .expect("lasso coverage is partial")
                .shares_allocation(&lasso)
        );

        let inverted = invert(&rect);
        let selected = Selection::Active(inverted.clone());
        let captured = capture_coverage(&selected).unwrap();
        assert_eq!(captured.scope, GenerationScope::CurrentSelection);
        let kept = captured.mask.expect("an inverted rectangle is partial");
        assert!(kept.shares_allocation(&inverted));
        assert_eq!(kept.coverage(1, 1), 0);
        assert_eq!(scope_label_for(&selected), "Current selection");

        let empty = rectangle(4, 4, 10, 10, 2, 2).unwrap();
        let selected = Selection::Active(empty);
        assert_eq!(
            capture_coverage(&selected),
            Err(CaptureError::EmptySelection)
        );
        assert!(active_selection_is_empty(&selected));
        assert_eq!(scope_label_for(&selected), "Current selection");
        assert_eq!(
            live_coverage(&selected),
            LiveCoverage {
                label: "Current selection",
                empty: true,
            }
        );
        assert_eq!(
            live_coverage(&Selection::Inactive),
            LiveCoverage {
                label: "Entire canvas",
                empty: false,
            }
        );
    }

    #[test]
    fn coverage_scales_alpha_once_and_leaves_a_full_mask_unchanged() {
        use lascaux_core::{full, rectangle};

        let mut pixels = vec![
            [9, 8, 7, 0],
            [9, 8, 7, 1],
            [9, 8, 7, 127],
            [9, 8, 7, 128],
            [9, 8, 7, 254],
            [9, 8, 7, 255],
        ];
        let original = pixels.clone();
        let mask = full(6, 1);
        apply_coverage(&mut pixels, 6, 1, &mask).unwrap();
        assert_eq!(pixels, original);

        let mut partial = vec![[4, 5, 6, 255], [4, 5, 6, 200], [4, 5, 6, 10], [1, 2, 3, 0]];
        let mask = CoverageMask::try_from_samples(4, 1, &[0, 128, 10, 255]).unwrap();
        apply_coverage(&mut partial, 4, 1, &mask).unwrap();
        assert_eq!(partial[0], [4, 5, 6, 0]);
        assert_eq!(partial[1], [4, 5, 6, 100]);
        assert_eq!(partial[2], [4, 5, 6, 0]);
        assert_eq!(partial[3], [1, 2, 3, 0]);

        let mut again = partial.clone();
        apply_coverage(&mut again, 4, 1, &mask).unwrap();
        assert_ne!(
            again, partial,
            "a second pass would change partial coverage, so the caller applies it once"
        );

        let rect = rectangle(2, 2, 0, 0, 1, 2).unwrap();
        let mut canvas = vec![[8, 0, 0, 180]; 4];
        apply_coverage(&mut canvas, 2, 2, &rect).unwrap();
        assert_eq!(canvas[0], [8, 0, 0, 180]);
        assert_eq!(canvas[1], [8, 0, 0, 0]);
        assert_eq!(canvas[2], [8, 0, 0, 180]);
        assert_eq!(canvas[3], [8, 0, 0, 0]);

        let mut mismatched = vec![[1, 2, 3, 255]; 4];
        let before = mismatched.clone();
        assert_eq!(
            apply_coverage(&mut mismatched, 2, 2, &full(1, 1)),
            Err(PlanError::MalformedImage)
        );
        assert_eq!(mismatched, before);
    }
}
