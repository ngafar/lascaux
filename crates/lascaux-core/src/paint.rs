//! One hard-round stroke on a single layer.

use thiserror::Error;

use crate::document::{self, Document, DocumentError, LayerId, Opacity, Rgba};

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
pub fn paint_stroke(document: &Document, stroke: &Stroke) -> Result<Option<Document>, PaintError> {
    if !(stroke.diameter.is_finite() && stroke.diameter > 0.0) {
        return Err(PaintError::InvalidSize);
    }
    if stroke.points.is_empty() {
        return Err(PaintError::EmptyStroke);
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
    if opacity.value() == 0.0 {
        return Ok(None);
    }

    let width = document.width();
    let height = document.height();
    let radius = stroke.diameter * 0.5;
    let centers = stamp_centers(&stroke.points, width, height, radius);
    let Some((origin_x, origin_y, span_x, span_y)) = dirty_rect(width, height, radius, &centers)
    else {
        return Ok(None);
    };

    let mut mask = Mask {
        origin_x,
        origin_y,
        span_x,
        covered: vec![false; span_x * span_y],
    };
    for center in &centers {
        stamp(width, height, radius, *center, &mut mask);
    }

    let tool = stroke.tool;
    let color = stroke.color;
    let opacity = opacity.value();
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
            let updated = match tool {
                StrokeTool::Brush => document::source_over(
                    pixels[pixel_index],
                    Rgba {
                        r: color[0],
                        g: color[1],
                        b: color[2],
                        a: 255,
                    },
                    opacity,
                ),
                StrokeTool::Eraser => erase(pixels[pixel_index], opacity),
            };
            if updated != pixels[pixel_index] {
                changed = true;
                pixels[pixel_index] = updated;
            }
        }
    })?;
    if changed { Ok(Some(next)) } else { Ok(None) }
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

/// Stamps along each segment, clipped to the canvas plus the brush radius.
///
/// Spacing is half a pixel for a small brush and the radius for a larger one,
/// which keeps neighboring disks overlapping.
fn stamp_centers(points: &[[f32; 2]], width: u32, height: u32, radius: f32) -> Vec<[f32; 2]> {
    let step = if radius >= 1.0 { radius } else { 0.5 };
    let margin = radius + 1.0;
    let mut centers = Vec::new();
    if points.len() == 1 {
        if stamp_bounds(width, height, radius, points[0]).is_some() {
            centers.push(points[0]);
        }
        return centers;
    }
    for pair in points.windows(2) {
        let Some((start, end)) =
            clip_segment(pair[0], pair[1], width as f32, height as f32, margin)
        else {
            continue;
        };
        push_segment(&mut centers, start, end, step);
    }
    centers
}

fn push_segment(centers: &mut Vec<[f32; 2]>, start: [f32; 2], end: [f32; 2], step: f32) {
    let delta_x = end[0] - start[0];
    let delta_y = end[1] - start[1];
    let length = (delta_x * delta_x + delta_y * delta_y).sqrt();
    centers.push(start);
    if length == 0.0 {
        return;
    }
    let steps = (length / step).ceil().max(1.0) as usize;
    for index in 1..=steps {
        let t = index as f32 / steps as f32;
        centers.push([start[0] + delta_x * t, start[1] + delta_y * t]);
    }
}

/// Portion of the segment that meets the canvas expanded by `margin`.
fn clip_segment(
    from: [f32; 2],
    to: [f32; 2],
    width: f32,
    height: f32,
    margin: f32,
) -> Option<([f32; 2], [f32; 2])> {
    let delta_x = to[0] - from[0];
    let delta_y = to[1] - from[1];
    let mut enter = 0.0;
    let mut exit = 1.0;
    let edges = [
        (-delta_x, from[0] + margin),
        (delta_x, width + margin - from[0]),
        (-delta_y, from[1] + margin),
        (delta_y, height + margin - from[1]),
    ];
    for (direction, distance) in edges {
        if !clip_edge(direction, distance, &mut enter, &mut exit) {
            return None;
        }
    }
    Some((
        [from[0] + enter * delta_x, from[1] + enter * delta_y],
        [from[0] + exit * delta_x, from[1] + exit * delta_y],
    ))
}

fn clip_edge(direction: f32, distance: f32, enter: &mut f32, exit: &mut f32) -> bool {
    if direction == 0.0 {
        return distance >= 0.0;
    }
    let t = distance / direction;
    if direction < 0.0 {
        if t > *exit {
            return false;
        }
        if t > *enter {
            *enter = t;
        }
    } else if t < *enter {
        return false;
    } else if t < *exit {
        *exit = t;
    }
    true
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
        let Some((x0, y0, x1, y1)) = stamp_bounds(width, height, radius, *center) else {
            continue;
        };
        any = true;
        min_x = min_x.min(x0);
        min_y = min_y.min(y0);
        max_x = max_x.max(x1);
        max_y = max_y.max(y1);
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

/// Inclusive-exclusive pixel bounds a stamp can cover, or `None` when it misses the canvas.
fn stamp_bounds(
    width: u32,
    height: u32,
    radius: f32,
    center: [f32; 2],
) -> Option<(u32, u32, u32, u32)> {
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
    Some((x0, y0, x1, y1))
}

struct Mask {
    origin_x: u32,
    origin_y: u32,
    span_x: usize,
    covered: Vec<bool>,
}

fn stamp(width: u32, height: u32, radius: f32, center: [f32; 2], mask: &mut Mask) {
    let Some((x0, y0, x1, y1)) = stamp_bounds(width, height, radius, center) else {
        return;
    };
    let limit = radius * radius;
    for y in y0..y1 {
        for x in x0..x1 {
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

/// Hard disk around the pixel center, plus the pixel square that contains the stamp.
fn covers(center: [f32; 2], limit: f32, x: u32, y: u32) -> bool {
    let dx = x as f32 + 0.5 - center[0];
    let dy = y as f32 + 0.5 - center[1];
    if dx * dx + dy * dy <= limit {
        return true;
    }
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
