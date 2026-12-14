use std::collections::HashSet;
use std::sync::Arc;

use thiserror::Error;

/// No live selection, or a canvas-sized coverage mask.
///
/// [`Selection::Inactive`] does not gate paint. [`Selection::Active`] does,
/// including a mask whose samples are all 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    Inactive,
    Active(CoverageMask),
}

/// Canvas-sized 8-bit coverage. 0 is outside, 255 is inside, and 1 through 254
/// is partial coverage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoverageMask {
    width: u32,
    height: u32,
    samples: Arc<[u8]>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionMode {
    #[default]
    Replace,
    Add,
    Subtract,
    Intersect,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SelectionError {
    #[error("selection is empty")]
    Empty,
    #[error("selection point must be finite")]
    Invalid,
    #[error("selection is too large")]
    Excessive,
    #[error("coverage mask has the wrong length")]
    Length,
}

const MAX_POLYGON_POINTS: usize = 100_000;
/// Tallest canvas a document can store, one pixel wide.
const TALLEST_CANVAS: u64 = 64_000_000;
/// Scanline tests, crossing sorts, and boundary walks for one clipped polygon.
///
/// A four-edge outline of the tallest canvas is the budget: one test per edge
/// per row, two sort steps per edge per row, and a walk of each vertical edge.
/// 100_000 edges over 4_096 rows exceed it before the mask is allocated.
const MAX_POLYGON_WORK: u64 = {
    let rows = TALLEST_CANVAS;
    let edges = 4;
    let sort_steps_per_edge = 2;
    let vertical_edges = 2;
    rows * edges + rows * edges * sort_steps_per_edge + rows * vertical_edges
};

impl CoverageMask {
    /// Builds a mask from row-major samples.
    ///
    /// Every byte is legal. A length other than `width * height` returns
    /// [`SelectionError::Length`]. An area that does not fit in memory returns
    /// [`SelectionError::Excessive`].
    pub fn try_from_samples(
        width: u32,
        height: u32,
        samples: &[u8],
    ) -> Result<Self, SelectionError> {
        let len = canvas_len(width, height)?;
        if samples.len() != len {
            return Err(SelectionError::Length);
        }
        Ok(Self {
            width,
            height,
            samples: Arc::from(samples),
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Row-major coverage. A coordinate outside the mask reads as 0.
    pub fn coverage(&self, x: u32, y: u32) -> u8 {
        if x >= self.width || y >= self.height {
            return 0;
        }
        self.samples[(y as usize) * (self.width as usize) + (x as usize)]
    }

    pub fn samples(&self) -> &[u8] {
        &self.samples
    }

    pub fn shares_allocation(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.samples, &other.samples)
    }

    /// Identity of the shared sample allocation.
    pub fn allocation(&self) -> usize {
        Arc::as_ptr(&self.samples) as *const u8 as usize
    }
}

/// Half-open pixel rectangle `[x, x + width) × [y, y + height)`, clipped to the canvas.
///
/// `width == 0` or `height == 0` returns [`SelectionError::Empty`]. A rectangle
/// that misses the canvas is an all-zero mask.
pub fn rectangle(
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    rect_width: u32,
    rect_height: u32,
) -> Result<CoverageMask, SelectionError> {
    if rect_width == 0 || rect_height == 0 {
        return Err(SelectionError::Empty);
    }
    let len = canvas_len(width, height)?;
    let mut samples = vec![0u8; len];
    let x0 = i64::from(x);
    let y0 = i64::from(y);
    let x1 = x0 + i64::from(rect_width);
    let y1 = y0 + i64::from(rect_height);
    let left = x0.clamp(0, i64::from(width));
    let right = x1.clamp(0, i64::from(width));
    let top = y0.clamp(0, i64::from(height));
    let bottom = y1.clamp(0, i64::from(height));
    if left < right && top < bottom && width > 0 {
        let left = left as u32;
        let right = right as u32;
        let top = top as u32;
        let bottom = bottom as u32;
        for py in top..bottom {
            for px in left..right {
                samples[(py * width + px) as usize] = 255;
            }
        }
    }
    Ok(CoverageMask {
        width,
        height,
        samples: samples.into(),
    })
}

/// Even-odd fill of `points`, closed from the last point to the first.
///
/// A pixel is inside when its center `(px + 0.5, py + 0.5)` is inside, and a
/// center that lands on an edge is inside. Fewer than 3 points returns
/// [`SelectionError::Empty`]. A non-finite point returns [`SelectionError::Invalid`].
/// More than 100_000 points, or more edge-row visits than a four-edge outline
/// of the tallest canvas after clipping, returns [`SelectionError::Excessive`]
/// before a mask is allocated. A finite coordinate whose clip math is not
/// finite does too.
pub fn polygon(
    width: u32,
    height: u32,
    points: &[[f32; 2]],
) -> Result<CoverageMask, SelectionError> {
    if points.len() < 3 {
        return Err(SelectionError::Empty);
    }
    if points.len() > MAX_POLYGON_POINTS {
        return Err(SelectionError::Excessive);
    }
    if points
        .iter()
        .any(|point| !point[0].is_finite() || !point[1].is_finite())
    {
        return Err(SelectionError::Invalid);
    }
    let len = canvas_len(width, height)?;
    let clipped = clip_polygon(width, height, points)?;
    if clipped.len() < 3 {
        return Ok(CoverageMask {
            width,
            height,
            samples: vec![0u8; len].into(),
        });
    }
    polygon_work(width, height, &clipped)?;
    let mut samples = vec![0u8; len];
    if len > 0 {
        fill_polygon(&mut samples, width, height, &clipped);
    }
    Ok(CoverageMask {
        width,
        height,
        samples: samples.into(),
    })
}

/// A mask of 255 for every pixel.
pub fn full(width: u32, height: u32) -> CoverageMask {
    let len = canvas_len(width, height).expect("canvas area fits in memory");
    CoverageMask {
        width,
        height,
        samples: vec![255u8; len].into(),
    }
}

/// Returns `255 - sample` for every sample.
pub fn invert(mask: &CoverageMask) -> CoverageMask {
    let samples: Arc<[u8]> = mask.samples.iter().map(|sample| 255 - sample).collect();
    CoverageMask {
        width: mask.width,
        height: mask.height,
        samples,
    }
}

/// Combines `incoming` with `current`.
///
/// [`Selection::Inactive`] becomes `incoming` for replace, add, and intersect.
/// Subtract leaves it inactive. An active selection uses replace, per-sample
/// `max`, `current * (255 - incoming) / 255`, or per-sample `min`. An all-zero
/// result stays active.
pub fn combine(current: &Selection, mode: SelectionMode, incoming: &CoverageMask) -> Selection {
    match (current, mode) {
        (Selection::Inactive, SelectionMode::Subtract) => Selection::Inactive,
        (Selection::Inactive, _) => Selection::Active(incoming.clone()),
        (Selection::Active(_), SelectionMode::Replace) => Selection::Active(incoming.clone()),
        (Selection::Active(current), mode) => Selection::Active(blend(current, incoming, mode)),
    }
}

/// Mask bytes in `retained` that the current selection does not already share.
///
/// [`Selection::Inactive`] holds no mask bytes. One shared allocation counts
/// once. `None` means the total overflowed `u64`.
pub fn retained_mask_bytes(current: &Selection, retained: &[&Selection]) -> Option<u64> {
    let mut seen = HashSet::new();
    if let Selection::Active(mask) = current {
        seen.insert(mask.samples.as_ptr());
    }
    let mut total = 0u64;
    for selection in retained {
        let Selection::Active(mask) = selection else {
            continue;
        };
        if !seen.insert(mask.samples.as_ptr()) {
            continue;
        }
        let len = u64::try_from(mask.samples.len()).ok()?;
        total = total.checked_add(len)?;
    }
    Some(total)
}

fn blend(current: &CoverageMask, incoming: &CoverageMask, mode: SelectionMode) -> CoverageMask {
    let samples: Arc<[u8]> = if current.width == incoming.width && current.height == incoming.height
    {
        current
            .samples
            .iter()
            .zip(incoming.samples.iter())
            .map(|(current, incoming)| blend_sample(*current, *incoming, mode))
            .collect()
    } else {
        let mut samples = Vec::with_capacity(incoming.samples.len());
        for y in 0..incoming.height {
            for x in 0..incoming.width {
                samples.push(blend_sample(
                    current.coverage(x, y),
                    incoming.coverage(x, y),
                    mode,
                ));
            }
        }
        samples.into()
    };
    CoverageMask {
        width: incoming.width,
        height: incoming.height,
        samples,
    }
}

fn blend_sample(current: u8, incoming: u8, mode: SelectionMode) -> u8 {
    match mode {
        SelectionMode::Replace => incoming,
        SelectionMode::Add => current.max(incoming),
        SelectionMode::Subtract => (u16::from(current) * u16::from(255 - incoming) / 255) as u8,
        SelectionMode::Intersect => current.min(incoming),
    }
}

fn canvas_len(width: u32, height: u32) -> Result<usize, SelectionError> {
    let width = usize::try_from(width).map_err(|_| SelectionError::Excessive)?;
    let height = usize::try_from(height).map_err(|_| SelectionError::Excessive)?;
    width.checked_mul(height).ok_or(SelectionError::Excessive)
}

fn clip_polygon(
    width: u32,
    height: u32,
    points: &[[f32; 2]],
) -> Result<Vec<[f64; 2]>, SelectionError> {
    let mut output: Vec<[f64; 2]> = points
        .iter()
        .map(|point| [f64::from(point[0]), f64::from(point[1])])
        .collect();
    let right = f64::from(width);
    let bottom = f64::from(height);
    output = clip_plane(
        &output,
        |point| point[0] >= 0.0,
        |start, end| intersect_vertical(start, end, 0.0),
    )?;
    output = clip_plane(
        &output,
        |point| point[0] <= right,
        |start, end| intersect_vertical(start, end, right),
    )?;
    output = clip_plane(
        &output,
        |point| point[1] >= 0.0,
        |start, end| intersect_horizontal(start, end, 0.0),
    )?;
    output = clip_plane(
        &output,
        |point| point[1] <= bottom,
        |start, end| intersect_horizontal(start, end, bottom),
    )?;
    if output
        .iter()
        .any(|point| !point[0].is_finite() || !point[1].is_finite())
    {
        return Err(SelectionError::Excessive);
    }
    Ok(output)
}

fn clip_plane(
    input: &[[f64; 2]],
    inside: impl Fn([f64; 2]) -> bool,
    cross: impl Fn([f64; 2], [f64; 2]) -> Result<[f64; 2], SelectionError>,
) -> Result<Vec<[f64; 2]>, SelectionError> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    let mut output = Vec::new();
    let mut previous = *input.last().expect("polygon has a point");
    let mut previous_inside = inside(previous);
    for &point in input {
        let point_inside = inside(point);
        if point_inside {
            if !previous_inside {
                output.push(cross(previous, point)?);
            }
            output.push(point);
        } else if previous_inside {
            output.push(cross(previous, point)?);
        }
        previous = point;
        previous_inside = point_inside;
    }
    Ok(output)
}

fn intersect_vertical(start: [f64; 2], end: [f64; 2], x: f64) -> Result<[f64; 2], SelectionError> {
    let dx = end[0] - start[0];
    if dx == 0.0 || !dx.is_finite() {
        return Err(SelectionError::Excessive);
    }
    let t = (x - start[0]) / dx;
    let y = start[1] + t * (end[1] - start[1]);
    if !t.is_finite() || !y.is_finite() {
        return Err(SelectionError::Excessive);
    }
    Ok([x, y])
}

fn intersect_horizontal(
    start: [f64; 2],
    end: [f64; 2],
    y: f64,
) -> Result<[f64; 2], SelectionError> {
    let dy = end[1] - start[1];
    if dy == 0.0 || !dy.is_finite() {
        return Err(SelectionError::Excessive);
    }
    let t = (y - start[1]) / dy;
    let x = start[0] + t * (end[0] - start[0]);
    if !t.is_finite() || !x.is_finite() {
        return Err(SelectionError::Excessive);
    }
    Ok([x, y])
}

fn polygon_work(width: u32, height: u32, points: &[[f64; 2]]) -> Result<(), SelectionError> {
    let edges = u64::try_from(points.len()).map_err(|_| SelectionError::Excessive)?;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut boundary = 0u64;
    let mut previous = *points.last().expect("polygon has at least 3 points");
    for point in points {
        boundary = boundary
            .checked_add(edge_visits(previous, *point, width, height))
            .ok_or(SelectionError::Excessive)?;
        min_y = min_y.min(point[1]);
        max_y = max_y.max(point[1]);
        previous = *point;
    }
    let rows = row_count(min_y, max_y, height);
    let scan = rows.checked_mul(edges).ok_or(SelectionError::Excessive)?;
    let sort = scan
        .checked_mul(ceil_log2(edges))
        .ok_or(SelectionError::Excessive)?;
    let work = scan
        .checked_add(sort)
        .and_then(|total| total.checked_add(boundary))
        .ok_or(SelectionError::Excessive)?;
    if work > MAX_POLYGON_WORK {
        return Err(SelectionError::Excessive);
    }
    Ok(())
}

fn edge_visits(start: [f64; 2], end: [f64; 2], width: u32, height: u32) -> u64 {
    let min_y = start[1].min(end[1]);
    let max_y = start[1].max(end[1]);
    let rows = row_count(min_y, max_y, height);
    if start[1] != end[1] {
        return rows;
    }
    let mut columns = 0u64;
    for y in rows_in(min_y, max_y, height) {
        if f64::from(y) + 0.5 == start[1] {
            columns = columns.saturating_add(u64::from(width));
        }
    }
    rows.saturating_add(columns)
}

fn ceil_log2(value: u64) -> u64 {
    if value <= 1 {
        return 1;
    }
    u64::from(u64::BITS - (value - 1).leading_zeros())
}

fn row_count(min_y: f64, max_y: f64, height: u32) -> u64 {
    let rows = rows_in(min_y, max_y, height);
    u64::from(rows.end.saturating_sub(rows.start))
}

fn fill_polygon(samples: &mut [u8], width: u32, height: u32, points: &[[f64; 2]]) {
    let mut edges = Vec::with_capacity(points.len());
    let mut previous = *points.last().expect("polygon has at least 3 points");
    for point in points {
        edges.push((previous, *point));
        previous = *point;
    }
    for &(start, end) in &edges {
        mark_centers_on_segment(samples, width, height, start, end);
    }

    let (min_y, max_y) = points
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |span, point| {
            (span.0.min(point[1]), span.1.max(point[1]))
        });
    let mut crossings = Vec::new();
    for y in rows_in(min_y, max_y, height) {
        let py = f64::from(y) + 0.5;
        crossings.clear();
        for &(start, end) in &edges {
            if let Some(x) = crossing_x(start, end, py) {
                crossings.push(x);
            }
        }
        crossings.sort_unstable_by(f64::total_cmp);
        let mut index = 0;
        while index + 1 < crossings.len() {
            let left = crossings[index];
            let right = crossings[index + 1];
            index += 2;
            let Some((x0, x1)) = strict_span(left, right, width) else {
                continue;
            };
            for x in x0..x1 {
                samples[(y * width + x) as usize] = 255;
            }
        }
    }
}

fn mark_centers_on_segment(
    samples: &mut [u8],
    width: u32,
    height: u32,
    start: [f64; 2],
    end: [f64; 2],
) {
    let min_y = start[1].min(end[1]);
    let max_y = start[1].max(end[1]);
    if start[1] == end[1] {
        for y in rows_in(min_y, max_y, height) {
            let cy = f64::from(y) + 0.5;
            if cy != start[1] {
                continue;
            }
            let min_x = start[0].min(end[0]);
            let max_x = start[0].max(end[0]);
            for x in 0..width {
                let center = [f64::from(x) + 0.5, cy];
                if center[0] >= min_x && center[0] <= max_x {
                    samples[(y * width + x) as usize] = 255;
                }
            }
        }
        return;
    }
    for y in rows_in(min_y, max_y, height) {
        let cy = f64::from(y) + 0.5;
        if cy < min_y || cy > max_y {
            continue;
        }
        let t = (cy - start[1]) / (end[1] - start[1]);
        if !(0.0..=1.0).contains(&t) {
            continue;
        }
        let cx = start[0] + t * (end[0] - start[0]);
        if !cx.is_finite() {
            continue;
        }
        let guess = (cx - 0.5).round();
        if !guess.is_finite() {
            continue;
        }
        let guess = guess as i64;
        for x in guess.saturating_sub(1)..=guess.saturating_add(1) {
            if x < 0 || x >= i64::from(width) {
                continue;
            }
            let x = x as u32;
            if on_segment(start, end, [f64::from(x) + 0.5, cy]) {
                samples[(y * width + x) as usize] = 255;
            }
        }
    }
}

fn on_segment(start: [f64; 2], end: [f64; 2], point: [f64; 2]) -> bool {
    let abx = end[0] - start[0];
    let aby = end[1] - start[1];
    let apx = point[0] - start[0];
    let apy = point[1] - start[1];
    if abx * apy - aby * apx != 0.0 {
        return false;
    }
    let dot = apx * abx + apy * aby;
    if dot < 0.0 {
        return false;
    }
    let length_sq = abx * abx + aby * aby;
    dot <= length_sq
}

fn crossing_x(start: [f64; 2], end: [f64; 2], y: f64) -> Option<f64> {
    if (start[1] > y) == (end[1] > y) {
        return None;
    }
    let dy = end[1] - start[1];
    if dy == 0.0 {
        return None;
    }
    let t = (y - start[1]) / dy;
    let x = start[0] + t * (end[0] - start[0]);
    x.is_finite().then_some(x)
}

fn strict_span(left: f64, right: f64, width: u32) -> Option<(u32, u32)> {
    if width == 0 || left >= right {
        return None;
    }
    let width_f = f64::from(width);
    let first = (left - 0.5).floor() + 1.0;
    let last_exclusive = (right - 0.5).ceil();
    if !first.is_finite() || !last_exclusive.is_finite() {
        return None;
    }
    let start = if first <= 0.0 {
        0
    } else if first >= width_f {
        return None;
    } else {
        first as u32
    };
    let end = if last_exclusive <= 0.0 {
        return None;
    } else if last_exclusive >= width_f {
        width
    } else {
        last_exclusive as u32
    };
    (start < end).then_some((start, end))
}

fn rows_in(min_y: f64, max_y: f64, height: u32) -> std::ops::Range<u32> {
    if height == 0 || !(min_y.is_finite() && max_y.is_finite()) || min_y > max_y {
        return 0..0;
    }
    let height_f = f64::from(height);
    let start = (min_y - 0.5).ceil();
    let end = (max_y - 0.5).floor() + 1.0;
    if !start.is_finite() || !end.is_finite() {
        return 0..0;
    }
    let start = if start <= 0.0 {
        0
    } else if start >= height_f {
        return 0..0;
    } else {
        start as u32
    };
    let end = if end <= 0.0 {
        return 0..0;
    } else if end >= height_f {
        height
    } else {
        end as u32
    };
    start..end
}
