use thiserror::Error;

use crate::document::{self, Document, DocumentError, LayerId, Opacity, Rgba};
use crate::selection::CoverageMask;

/// Brush or eraser. The eraser ignores color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrokeTool {
    Brush,
    Eraser,
}

/// A finished stroke in document pixels.
///
/// `points` are document coordinates. Pixel `(x, y)` covers `[x, x + 1)` by `[y, y + 1)`.
/// `diameter` is the brush diameter in document pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub layer: LayerId,
    pub tool: StrokeTool,
    pub color: [u8; 3],
    pub diameter: f32,
    pub opacity: f32,
    pub points: Vec<[f32; 2]>,
}

/// Largest brush diameter, in document pixels.
const MAX_DIAMETER: f32 = 8_192.0;
/// Largest accepted sample list. A longer list is rejected before rasterization.
const MAX_POINTS: usize = 100_000;
/// Interpolated dab positions, including repeated samples.
const MAX_STAMPS: usize = 250_000;
/// Pixel visits while testing stamps. Overlapping stamps count again.
const MAX_STAMP_VISITS: u64 = 256_000_000;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PaintError {
    #[error(transparent)]
    Document(#[from] DocumentError),
    #[error("brush size must be finite and greater than 0")]
    InvalidSize,
    #[error("stroke has no points")]
    EmptyStroke,
    #[error("stroke point must be finite")]
    InvalidPoint,
    #[error("brush stroke needs a color")]
    MissingColor,
    #[error("stroke is too large to paint")]
    ExcessiveStroke,
    #[error("coverage mask does not match the document")]
    CoverageSize,
}

/// Paints `stroke` onto its layer and returns the new document.
///
/// `Ok(None)` means the stroke is valid and no pixel changed.
/// Samples are joined by straight segments. Stamps stay at most one radius
/// apart, and at most half a pixel apart when the radius is smaller, so a
/// fast stroke does not leave gaps. Each covered pixel is blended once.
/// Brush uses source-over. Eraser scales pixel alpha by `1 - opacity` and
/// clears the pixel when the alpha lands on 0.
/// The input document is unchanged. Other layers keep their buffers.
/// A brush wider than 8192 pixels, more than 100_000 samples, non-finite
/// geometry, or too much stamp work returns [`PaintError::ExcessiveStroke`]
/// before any pixel buffer is allocated.
///
/// `coverage` gates each painted pixel. `None` paints the same pixels as a
/// stroke with no mask. A mask whose width or height differs from the document
/// returns [`PaintError::CoverageSize`]. Sample 0 skips the pixel. Sample 255
/// keeps the stroke opacity. Any other sample multiplies that opacity by
/// `sample / 255` before the brush source-over or the eraser alpha scale. A
/// scaled opacity of 0 skips the pixel.
pub fn paint_stroke(
    document: &Document,
    stroke: &Stroke,
    coverage: Option<&CoverageMask>,
) -> Result<Option<Document>, PaintError> {
    let Some(opacity) = stroke_opacity(document, stroke, coverage)? else {
        return Ok(None);
    };

    let width = document.width();
    let height = document.height();
    let radius = stroke.diameter * 0.5;
    let centers = plan_stroke(&stroke.points, width, height, radius)?.centers;
    let Some((origin_x, origin_y, span_x, span_y)) = dirty_rect(width, height, radius, &centers)
    else {
        return Ok(None);
    };

    let cells = span_x
        .checked_mul(span_y)
        .ok_or(PaintError::ExcessiveStroke)?;
    let mut mask = Mask {
        origin_x,
        origin_y,
        span_x,
        covered: vec![false; cells],
    };
    for center in &centers {
        stamp(width, height, radius, *center, &mut mask);
    }

    let tool = stroke.tool;
    let color = stroke.color;
    let mut changed = false;
    let next = document.edit_layer_pixels(stroke.layer, |pixels| {
        for (index, is_covered) in mask.covered.iter().copied().enumerate() {
            if !is_covered {
                continue;
            }
            let local_x = index % span_x;
            let local_y = index / span_x;
            let x = origin_x + u32::try_from(local_x).unwrap_or(0);
            let y = origin_y + u32::try_from(local_y).unwrap_or(0);
            let Some(pixel_index) = pixel_index(width, x, y) else {
                continue;
            };
            let pixel_opacity = match coverage {
                None => opacity,
                Some(coverage) => {
                    let sample = coverage.coverage(x, y);
                    if sample == 0 {
                        continue;
                    }
                    if sample == 255 {
                        opacity
                    } else {
                        let scaled = opacity * (f32::from(sample) / 255.0);
                        if scaled == 0.0 {
                            continue;
                        }
                        scaled
                    }
                }
            };
            let updated = match tool {
                StrokeTool::Brush => document::source_over(
                    pixels[pixel_index],
                    Rgba {
                        r: color[0],
                        g: color[1],
                        b: color[2],
                        a: 255,
                    },
                    pixel_opacity,
                ),
                StrokeTool::Eraser => erase(pixels[pixel_index], pixel_opacity),
            };
            if updated != pixels[pixel_index] {
                changed = true;
                pixels[pixel_index] = updated;
            }
        }
    })?;
    if changed { Ok(Some(next)) } else { Ok(None) }
}

fn stroke_opacity(
    document: &Document,
    stroke: &Stroke,
    coverage: Option<&CoverageMask>,
) -> Result<Option<f32>, PaintError> {
    if !(stroke.diameter.is_finite() && stroke.diameter > 0.0) {
        return Err(PaintError::InvalidSize);
    }
    if stroke.diameter > MAX_DIAMETER {
        return Err(PaintError::ExcessiveStroke);
    }
    if stroke.points.is_empty() {
        return Err(PaintError::EmptyStroke);
    }
    if stroke.points.len() > MAX_POINTS {
        return Err(PaintError::ExcessiveStroke);
    }
    if stroke
        .points
        .iter()
        .any(|point| !point[0].is_finite() || !point[1].is_finite())
    {
        return Err(PaintError::InvalidPoint);
    }
    let opacity = Opacity::new(stroke.opacity)?;
    if document.pixel(stroke.layer, 0, 0).is_err() {
        return Err(PaintError::Document(DocumentError::MissingLayer));
    }
    if let Some(mask) = coverage
        && (mask.width() != document.width() || mask.height() != document.height())
    {
        return Err(PaintError::CoverageSize);
    }
    if opacity.value() == 0.0 {
        Ok(None)
    } else {
        Ok(Some(opacity.value()))
    }
}

fn erase(pixel: Rgba, opacity: f32) -> Rgba {
    if opacity == 0.0 || pixel.a == 0 {
        return pixel;
    }
    if opacity == 1.0 {
        return Rgba::TRANSPARENT;
    }
    let alpha = document::round_channel(f32::from(pixel.a) * (1.0 - opacity));
    if alpha == 0 {
        Rgba::TRANSPARENT
    } else {
        Rgba { a: alpha, ..pixel }
    }
}

struct PlannedStamps {
    centers: Vec<[f32; 2]>,
    visits: u64,
    stamps: usize,
}

fn plan_stroke(
    points: &[[f32; 2]],
    width: u32,
    height: u32,
    radius: f32,
) -> Result<PlannedStamps, PaintError> {
    let step = stamp_step(radius);
    let margin = clip_margin(radius);
    let mut planned = PlannedStamps {
        centers: Vec::new(),
        visits: 0,
        stamps: 0,
    };
    if points.len() == 1 {
        push_center(&mut planned, width, height, radius, points[0])?;
        return Ok(planned);
    }
    for pair in points.windows(2) {
        let Clipped::Segment { start, end } =
            clip_segment(pair[0], pair[1], width as f32, height as f32, margin)?
        else {
            continue;
        };
        push_segment(&mut planned, width, height, radius, start, end, step)?;
    }
    Ok(planned)
}

fn plan_extension(
    previous: [f32; 2],
    points: &[[f32; 2]],
    width: u32,
    height: u32,
    radius: f32,
    visits: u64,
    stamps: usize,
) -> Result<PlannedStamps, PaintError> {
    let step = stamp_step(radius);
    let margin = clip_margin(radius);
    let mut planned = PlannedStamps {
        centers: Vec::new(),
        visits,
        stamps,
    };
    let mut prev = previous;
    for point in points {
        let Clipped::Segment { start, end } =
            clip_segment(prev, *point, width as f32, height as f32, margin)?
        else {
            prev = *point;
            continue;
        };
        push_segment(&mut planned, width, height, radius, start, end, step)?;
        prev = *point;
    }
    Ok(planned)
}

fn push_center(
    planned: &mut PlannedStamps,
    width: u32,
    height: u32,
    radius: f32,
    center: [f32; 2],
) -> Result<(), PaintError> {
    if !center[0].is_finite() || !center[1].is_finite() {
        return Err(PaintError::ExcessiveStroke);
    }
    if planned.stamps >= MAX_STAMPS {
        return Err(PaintError::ExcessiveStroke);
    }
    if let Some(bounds) = stamp_bounds(width, height, radius, center) {
        let area = u64::from(bounds.x1 - bounds.x0) * u64::from(bounds.y1 - bounds.y0);
        planned.visits = planned
            .visits
            .checked_add(area)
            .ok_or(PaintError::ExcessiveStroke)?;
        if planned.visits > MAX_STAMP_VISITS {
            return Err(PaintError::ExcessiveStroke);
        }
    }
    planned.stamps += 1;
    planned.centers.push(center);
    Ok(())
}

fn push_segment(
    planned: &mut PlannedStamps,
    width: u32,
    height: u32,
    radius: f32,
    start: [f32; 2],
    end: [f32; 2],
    step: f32,
) -> Result<(), PaintError> {
    let delta_x = end[0] - start[0];
    let delta_y = end[1] - start[1];
    if !delta_x.is_finite() || !delta_y.is_finite() {
        return Err(PaintError::ExcessiveStroke);
    }
    let length_sq = delta_x * delta_x + delta_y * delta_y;
    if !length_sq.is_finite() {
        return Err(PaintError::ExcessiveStroke);
    }
    let length = length_sq.sqrt();
    push_center(planned, width, height, radius, start)?;
    if length == 0.0 {
        return Ok(());
    }
    let steps_f = (length / step).ceil().max(1.0);
    if !steps_f.is_finite() || steps_f > MAX_STAMPS as f32 {
        return Err(PaintError::ExcessiveStroke);
    }
    let steps = steps_f as usize;
    for index in 1..=steps {
        let t = index as f32 / steps as f32;
        if !t.is_finite() {
            return Err(PaintError::ExcessiveStroke);
        }
        push_center(
            planned,
            width,
            height,
            radius,
            [start[0] + delta_x * t, start[1] + delta_y * t],
        )?;
    }
    Ok(())
}

enum Clipped {
    Outside,
    Segment { start: [f32; 2], end: [f32; 2] },
}

fn clip_segment(
    from: [f32; 2],
    to: [f32; 2],
    width: f32,
    height: f32,
    margin: f32,
) -> Result<Clipped, PaintError> {
    let delta_x = to[0] - from[0];
    let delta_y = to[1] - from[1];
    if !delta_x.is_finite() || !delta_y.is_finite() {
        return Err(PaintError::ExcessiveStroke);
    }
    let mut enter = 0.0;
    let mut exit = 1.0;
    let edges = [
        (-delta_x, from[0] + margin),
        (delta_x, width + margin - from[0]),
        (-delta_y, from[1] + margin),
        (delta_y, height + margin - from[1]),
    ];
    for (direction, distance) in edges {
        if !clip_edge(direction, distance, &mut enter, &mut exit)? {
            return Ok(Clipped::Outside);
        }
    }
    let start = [from[0] + enter * delta_x, from[1] + enter * delta_y];
    let end = [from[0] + exit * delta_x, from[1] + exit * delta_y];
    if !start[0].is_finite() || !start[1].is_finite() || !end[0].is_finite() || !end[1].is_finite()
    {
        return Err(PaintError::ExcessiveStroke);
    }
    Ok(Clipped::Segment { start, end })
}

fn clip_edge(
    direction: f32,
    distance: f32,
    enter: &mut f32,
    exit: &mut f32,
) -> Result<bool, PaintError> {
    if !direction.is_finite() || !distance.is_finite() {
        return Err(PaintError::ExcessiveStroke);
    }
    if direction == 0.0 {
        return Ok(distance >= 0.0);
    }
    let t = distance / direction;
    if !t.is_finite() {
        return Err(PaintError::ExcessiveStroke);
    }
    if direction < 0.0 {
        if t > *exit {
            return Ok(false);
        }
        if t > *enter {
            *enter = t;
        }
    } else if t < *enter {
        return Ok(false);
    } else if t < *exit {
        *exit = t;
    }
    Ok(true)
}

fn dirty_rect(
    width: u32,
    height: u32,
    radius: f32,
    centers: &[[f32; 2]],
) -> Option<(u32, u32, usize, usize)> {
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut any = false;
    for center in centers {
        let Some(bounds) = stamp_bounds(width, height, radius, *center) else {
            continue;
        };
        any = true;
        min_x = min_x.min(bounds.x0);
        min_y = min_y.min(bounds.y0);
        max_x = max_x.max(bounds.x1);
        max_y = max_y.max(bounds.y1);
    }
    if !any {
        return None;
    }
    let span_x = usize::try_from(max_x - min_x).ok()?;
    let span_y = usize::try_from(max_y - min_y).ok()?;
    if span_x == 0 || span_y == 0 {
        return None;
    }
    Some((min_x, min_y, span_x, span_y))
}

struct PixelBounds {
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
}

fn stamp_bounds(width: u32, height: u32, radius: f32, center: [f32; 2]) -> Option<PixelBounds> {
    let left = (center[0] - radius).min(center[0]);
    let right = (center[0] + radius).max(center[0]);
    let top = (center[1] - radius).min(center[1]);
    let bottom = (center[1] + radius).max(center[1]);
    if right < 0.0 || bottom < 0.0 || left >= width as f32 || top >= height as f32 {
        return None;
    }
    let x0 = if left < 0.0 { 0 } else { left.floor() as u32 };
    let y0 = if top < 0.0 { 0 } else { top.floor() as u32 };
    let x1 = if right >= width as f32 {
        width
    } else {
        right.floor() as u32 + 1
    };
    let y1 = if bottom >= height as f32 {
        height
    } else {
        bottom.floor() as u32 + 1
    };
    let x0 = x0.min(width);
    let y0 = y0.min(height);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(PixelBounds { x0, y0, x1, y1 })
}

fn stamp_step(radius: f32) -> f32 {
    if radius >= 1.0 { radius } else { 0.5 }
}

fn clip_margin(radius: f32) -> f32 {
    radius + 1.0
}

struct Mask {
    origin_x: u32,
    origin_y: u32,
    span_x: usize,
    covered: Vec<bool>,
}

fn stamp(width: u32, height: u32, radius: f32, center: [f32; 2], mask: &mut Mask) {
    let Some(bounds) = stamp_bounds(width, height, radius, center) else {
        return;
    };
    let limit = radius * radius;
    for y in bounds.y0..bounds.y1 {
        for x in bounds.x0..bounds.x1 {
            if !covers(center, limit, x, y) {
                continue;
            }
            let local_x = (x - mask.origin_x) as usize;
            let local_y = (y - mask.origin_y) as usize;
            let Some(index) = local_y
                .checked_mul(mask.span_x)
                .and_then(|row| row.checked_add(local_x))
            else {
                continue;
            };
            if let Some(cell) = mask.covered.get_mut(index) {
                *cell = true;
            }
        }
    }
}

fn covers(center: [f32; 2], limit: f32, x: u32, y: u32) -> bool {
    within_disk(center, limit, x, y) || stamp_sits_in_pixel(center, x, y)
}

fn within_disk(center: [f32; 2], limit: f32, x: u32, y: u32) -> bool {
    let dx = x as f32 + 0.5 - center[0];
    let dy = y as f32 + 0.5 - center[1];
    dx * dx + dy * dy <= limit
}

fn stamp_sits_in_pixel(center: [f32; 2], x: u32, y: u32) -> bool {
    let x = x as f32;
    let y = y as f32;
    center[0] >= x && center[0] < x + 1.0 && center[1] >= y && center[1] < y + 1.0
}

fn pixel_index(width: u32, x: u32, y: u32) -> Option<usize> {
    usize::try_from(y)
        .ok()?
        .checked_mul(usize::try_from(width).ok()?)?
        .checked_add(usize::try_from(x).ok()?)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokeStyle {
    pub layer: LayerId,
    pub tool: StrokeTool,
    pub color: [u8; 3],
    pub diameter: f32,
    pub opacity: f32,
}

/// Tight RGBA rectangle written by the latest [`StrokePreview`] update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewPatch {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// In-progress stroke kept for preview.
///
/// [`StrokePreview::start`] paints the samples it is given. [`StrokePreview::append`]
/// paints only samples added after that. Each covered pixel is blended once, the
/// same rule as [`paint_stroke`]. The document passed to `start` is left unchanged.
pub struct StrokePreview {
    layer: LayerId,
    tool: StrokeTool,
    color: [u8; 3],
    diameter: f32,
    opacity: f32,
    coverage_addr: Option<usize>,
    base_addr: usize,
    applied: usize,
    last_point: [f32; 2],
    visits: u64,
    stamps: usize,
    covered: Vec<u8>,
    document: Document,
    patch: Option<PreviewPatch>,
}

impl StrokePreview {
    /// Paints `stroke` onto a copy of `document`.
    ///
    /// `Ok(None)` means the stroke is valid and no pixel changed.
    pub fn start(
        document: &Document,
        stroke: &Stroke,
        coverage: Option<&CoverageMask>,
    ) -> Result<Option<Self>, PaintError> {
        let Some(opacity) = stroke_opacity(document, stroke, coverage)? else {
            return Ok(None);
        };
        let width = document.width();
        let height = document.height();
        let cells = (width as usize)
            .checked_mul(height as usize)
            .ok_or(PaintError::ExcessiveStroke)?;
        let mut preview = Self {
            layer: stroke.layer,
            tool: stroke.tool,
            color: stroke.color,
            diameter: stroke.diameter,
            opacity,
            coverage_addr: coverage_addr(coverage),
            base_addr: document
                .layer_pixels_addr(stroke.layer)
                .map_err(PaintError::Document)?,
            applied: 0,
            last_point: [0.0, 0.0],
            visits: 0,
            stamps: 0,
            covered: vec![0; cells],
            document: document.clone(),
            patch: None,
        };
        preview.paint_samples(&stroke.points, coverage)?;
        if preview.patch.is_none() {
            Ok(None)
        } else {
            Ok(Some(preview))
        }
    }

    pub fn matches(
        &self,
        document: &Document,
        style: StrokeStyle,
        coverage: Option<&CoverageMask>,
    ) -> bool {
        let Ok(addr) = document.layer_pixels_addr(style.layer) else {
            return false;
        };
        self.layer == style.layer
            && self.tool == style.tool
            && self.color == style.color
            && self.diameter == style.diameter
            && self.opacity == style.opacity
            && self.base_addr == addr
            && self.coverage_addr == coverage_addr(coverage)
    }

    pub fn applied(&self) -> usize {
        self.applied
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    /// Rectangle changed by the latest [`StrokePreview::start`] or [`StrokePreview::append`].
    ///
    /// A second call returns [`None`] until the next update.
    pub fn take_patch(&mut self) -> Option<PreviewPatch> {
        self.patch.take()
    }

    /// Paints `points` as samples after the ones already applied.
    pub fn append(
        &mut self,
        points: &[[f32; 2]],
        coverage: Option<&CoverageMask>,
    ) -> Result<(), PaintError> {
        if points.is_empty() {
            return Ok(());
        }
        if coverage_addr(coverage) != self.coverage_addr {
            return Err(PaintError::CoverageSize);
        }
        let total = self
            .applied
            .checked_add(points.len())
            .ok_or(PaintError::ExcessiveStroke)?;
        if total > MAX_POINTS {
            return Err(PaintError::ExcessiveStroke);
        }
        if points
            .iter()
            .any(|point| !point[0].is_finite() || !point[1].is_finite())
        {
            return Err(PaintError::InvalidPoint);
        }
        self.paint_samples(points, coverage)
    }

    fn paint_samples(
        &mut self,
        points: &[[f32; 2]],
        coverage: Option<&CoverageMask>,
    ) -> Result<(), PaintError> {
        if points.is_empty() {
            return Ok(());
        }
        let width = self.document.width();
        let height = self.document.height();
        let radius = self.diameter * 0.5;
        let planned = if self.applied == 0 {
            plan_stroke(points, width, height, radius)?
        } else if self.applied == 1 {
            let mut all = Vec::with_capacity(1 + points.len());
            all.push(self.last_point);
            all.extend_from_slice(points);
            plan_stroke(&all, width, height, radius)?
        } else {
            plan_extension(
                self.last_point,
                points,
                width,
                height,
                radius,
                self.visits,
                self.stamps,
            )?
        };
        self.visits = planned.visits;
        self.stamps = planned.stamps;
        let mut newly = Vec::new();
        let limit = radius * radius;
        for center in planned.centers {
            stamp_uncovered(
                width,
                height,
                radius,
                limit,
                center,
                &mut self.covered,
                &mut newly,
            );
        }
        self.patch = None;
        let mut min_x = width;
        let mut min_y = height;
        let mut max_x = 0u32;
        let mut max_y = 0u32;
        let mut changed = false;
        let tool = self.tool;
        let color = self.color;
        let opacity = self.opacity;
        self.document.edit_layer_pixels_mut(self.layer, |pixels| {
            for (x, y) in newly {
                let pixel_opacity = match coverage {
                    None => opacity,
                    Some(coverage) => {
                        let sample = coverage.coverage(x, y);
                        if sample == 0 {
                            continue;
                        }
                        if sample == 255 {
                            opacity
                        } else {
                            let scaled = opacity * (f32::from(sample) / 255.0);
                            if scaled == 0.0 {
                                continue;
                            }
                            scaled
                        }
                    }
                };
                let Some(index) = pixel_index(width, x, y) else {
                    continue;
                };
                let updated = match tool {
                    StrokeTool::Brush => document::source_over(
                        pixels[index],
                        Rgba {
                            r: color[0],
                            g: color[1],
                            b: color[2],
                            a: 255,
                        },
                        pixel_opacity,
                    ),
                    StrokeTool::Eraser => erase(pixels[index], pixel_opacity),
                };
                if updated != pixels[index] {
                    pixels[index] = updated;
                    changed = true;
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x + 1);
                    max_y = max_y.max(y + 1);
                }
            }
        })?;
        self.applied += points.len();
        self.last_point = points[points.len() - 1];
        if changed {
            let rect_width = max_x - min_x;
            let rect_height = max_y - min_y;
            self.patch = Some(PreviewPatch {
                x: min_x,
                y: min_y,
                width: rect_width,
                height: rect_height,
                rgba: self
                    .document
                    .composite_rect_rgba8(min_x, min_y, rect_width, rect_height),
            });
        }
        Ok(())
    }
}

fn coverage_addr(coverage: Option<&CoverageMask>) -> Option<usize> {
    coverage.map(|mask| mask.samples().as_ptr() as usize)
}

fn stamp_uncovered(
    width: u32,
    height: u32,
    radius: f32,
    limit: f32,
    center: [f32; 2],
    covered: &mut [u8],
    newly: &mut Vec<(u32, u32)>,
) {
    let Some(bounds) = stamp_bounds(width, height, radius, center) else {
        return;
    };
    let row = width as usize;
    for y in bounds.y0..bounds.y1 {
        for x in bounds.x0..bounds.x1 {
            if !covers(center, limit, x, y) {
                continue;
            }
            let index = y as usize * row + x as usize;
            if covered[index] == 0 {
                covered[index] = 1;
                newly.push((x, y));
            }
        }
    }
}
