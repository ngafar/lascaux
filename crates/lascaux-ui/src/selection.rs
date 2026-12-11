use lascaux_engine::{Command, CoverageMask, SelectionMode};

use crate::canvas::Tool;

pub(crate) struct Selecting {
    gesture: Option<Gesture>,
}

enum Gesture {
    Marquee { origin: [f32; 2], corner: [f32; 2] },
    Lasso { points: Vec<[f32; 2]> },
}

impl Selecting {
    pub fn new() -> Self {
        Self { gesture: None }
    }

    pub fn is_gesturing(&self) -> bool {
        self.gesture.is_some()
    }

    pub fn cancel(&mut self) {
        self.gesture = None;
    }

    pub fn begin(&mut self, tool: Tool, point: [f32; 2]) {
        self.gesture = match tool {
            Tool::Marquee => Some(Gesture::Marquee {
                origin: point,
                corner: point,
            }),
            Tool::Lasso => Some(Gesture::Lasso {
                points: vec![point],
            }),
            Tool::Brush | Tool::Eraser | Tool::Hand | Tool::Zoom => None,
        };
    }

    pub fn extend(&mut self, point: [f32; 2]) {
        match &mut self.gesture {
            Some(Gesture::Marquee { corner, .. }) => *corner = point,
            Some(Gesture::Lasso { points }) if points.last() != Some(&point) => {
                points.push(point);
            }
            Some(Gesture::Lasso { .. }) => {}
            None => {}
        }
    }

    pub fn end(&mut self, mode: SelectionMode) -> Option<Command> {
        match self.gesture.take()? {
            Gesture::Marquee { origin, corner } => {
                let (x, y, width, height) = marquee_bounds(origin, corner)?;
                Some(Command::SelectRectangle {
                    x,
                    y,
                    width,
                    height,
                    mode,
                })
            }
            Gesture::Lasso { points } => {
                if points.len() < 3 {
                    None
                } else {
                    Some(Command::SelectPolygon { points, mode })
                }
            }
        }
    }
}

pub(crate) fn marquee_bounds(origin: [f32; 2], corner: [f32; 2]) -> Option<(i32, i32, u32, u32)> {
    if !origin[0].is_finite()
        || !origin[1].is_finite()
        || !corner[0].is_finite()
        || !corner[1].is_finite()
    {
        return None;
    }
    let x0 = floor_i64(origin[0].min(corner[0]))?;
    let y0 = floor_i64(origin[1].min(corner[1]))?;
    let x1 = ceil_i64(origin[0].max(corner[0]))?;
    let y1 = ceil_i64(origin[1].max(corner[1]))?;
    let width = x1.checked_sub(x0)?;
    let height = y1.checked_sub(y0)?;
    if width == 0 || height == 0 {
        return None;
    }
    Some((
        i32::try_from(x0).ok()?,
        i32::try_from(y0).ok()?,
        u32::try_from(width).ok()?,
        u32::try_from(height).ok()?,
    ))
}

fn floor_i64(value: f32) -> Option<i64> {
    let floored = value.floor();
    if !floored.is_finite() || floored < i64::MIN as f32 || floored > i64::MAX as f32 {
        return None;
    }
    Some(floored as i64)
}

fn ceil_i64(value: f32) -> Option<i64> {
    let ceiled = value.ceil();
    if !ceiled.is_finite() || ceiled < i64::MIN as f32 || ceiled > i64::MAX as f32 {
        return None;
    }
    Some(ceiled as i64)
}

pub(crate) fn boundary_edges(mask: &CoverageMask) -> Vec<([f32; 2], [f32; 2])> {
    let width = mask.width();
    let height = mask.height();
    let samples = mask.samples();
    let inside = |x: u32, y: u32| samples[y as usize * width as usize + x as usize] > 0;
    let mut edges = Vec::new();
    for y in 0..=height {
        let mut x = 0;
        while x < width {
            let above = y > 0 && inside(x, y - 1);
            let below = y < height && inside(x, y);
            if above == below {
                x += 1;
                continue;
            }
            let start = x;
            x += 1;
            while x < width {
                let above = y > 0 && inside(x, y - 1);
                let below = y < height && inside(x, y);
                if above == below {
                    break;
                }
                x += 1;
            }
            let y = y as f32;
            edges.push(([start as f32, y], [x as f32, y]));
        }
    }
    for x in 0..=width {
        let mut y = 0;
        while y < height {
            let left = x > 0 && inside(x - 1, y);
            let right = x < width && inside(x, y);
            if left == right {
                y += 1;
                continue;
            }
            let start = y;
            y += 1;
            while y < height {
                let left = x > 0 && inside(x - 1, y);
                let right = x < width && inside(x, y);
                if left == right {
                    break;
                }
                y += 1;
            }
            let x = x as f32;
            edges.push(([x, start as f32], [x, y as f32]));
        }
    }
    edges
}

pub(crate) fn paint_overlay(
    painter: &egui::Painter,
    to_screen: egui::emath::TSTransform,
    pixels_per_point: f32,
    visible: egui::Rect,
    selecting: &Selecting,
    edges: &[([f32; 2], [f32; 2])],
) {
    let dash = 4.0 / pixels_per_point;
    for (from, to) in edges {
        dashed(
            painter,
            map_point(to_screen, *from),
            map_point(to_screen, *to),
            dash,
            visible,
        );
    }
    match &selecting.gesture {
        Some(Gesture::Marquee { origin, corner }) => {
            let Some((x, y, width, height)) = marquee_bounds(*origin, *corner) else {
                return;
            };
            let x = x as f32;
            let y = y as f32;
            let width = width as f32;
            let height = height as f32;
            let corners = [
                [x, y],
                [x + width, y],
                [x + width, y + height],
                [x, y + height],
            ];
            for index in 0..4 {
                dashed(
                    painter,
                    map_point(to_screen, corners[index]),
                    map_point(to_screen, corners[(index + 1) % 4]),
                    dash,
                    visible,
                );
            }
        }
        Some(Gesture::Lasso { points }) if points.len() >= 2 => {
            for pair in points.windows(2) {
                dashed(
                    painter,
                    map_point(to_screen, pair[0]),
                    map_point(to_screen, pair[1]),
                    dash,
                    visible,
                );
            }
            let last = points[points.len() - 1];
            dashed(
                painter,
                map_point(to_screen, last),
                map_point(to_screen, points[0]),
                dash,
                visible,
            );
        }
        Some(Gesture::Lasso { .. }) | None => {}
    }
}

fn map_point(to_screen: egui::emath::TSTransform, point: [f32; 2]) -> egui::Pos2 {
    to_screen.mul_pos(egui::pos2(point[0], point[1]))
}

fn dashed(
    painter: &egui::Painter,
    from: egui::Pos2,
    to: egui::Pos2,
    dash: f32,
    visible: egui::Rect,
) {
    let Some((from, to)) = clip_segment(from, to, visible) else {
        return;
    };
    let delta = to - from;
    let length = delta.length();
    if !length.is_finite() || length <= 0.0 || !dash.is_finite() || dash <= 0.0 {
        return;
    }
    let step = delta / length;
    if !step.x.is_finite() || !step.y.is_finite() {
        return;
    }
    let mut start = 0.0;
    let mut dark = true;
    for _ in 0..MAX_DASHES {
        let Some(end) = next_dash(start, dash, length) else {
            break;
        };
        let color = if dark {
            egui::Color32::BLACK
        } else {
            egui::Color32::WHITE
        };
        painter.line_segment(
            [from + step * start, from + step * end],
            egui::Stroke::new(1.0, color),
        );
        start = end;
        dark = !dark;
    }
}

const MAX_DASHES: u32 = 16_384;

fn next_dash(start: f32, dash: f32, length: f32) -> Option<f32> {
    if !start.is_finite()
        || !dash.is_finite()
        || !length.is_finite()
        || start >= length
        || dash <= 0.0
    {
        return None;
    }
    let end = (start + dash).min(length);
    (end.is_finite() && end > start).then_some(end)
}

#[cfg(test)]
fn dash_count(length: f32, dash: f32) -> u32 {
    let mut start = 0.0;
    let mut count = 0u32;
    while count < MAX_DASHES {
        let Some(end) = next_dash(start, dash, length) else {
            break;
        };
        start = end;
        count += 1;
    }
    count
}

fn clip_segment(
    from: egui::Pos2,
    to: egui::Pos2,
    bounds: egui::Rect,
) -> Option<(egui::Pos2, egui::Pos2)> {
    if !from.x.is_finite()
        || !from.y.is_finite()
        || !to.x.is_finite()
        || !to.y.is_finite()
        || !bounds.min.x.is_finite()
        || !bounds.min.y.is_finite()
        || !bounds.max.x.is_finite()
        || !bounds.max.y.is_finite()
        || bounds.max.x <= bounds.min.x
        || bounds.max.y <= bounds.min.y
    {
        return None;
    }
    let x0 = f64::from(from.x);
    let y0 = f64::from(from.y);
    let dx = f64::from(to.x) - x0;
    let dy = f64::from(to.y) - y0;
    if !dx.is_finite() || !dy.is_finite() {
        return None;
    }
    let mut enter = 0.0f64;
    let mut exit = 1.0f64;
    let edges = [
        (-dx, x0 - f64::from(bounds.min.x)),
        (dx, f64::from(bounds.max.x) - x0),
        (-dy, y0 - f64::from(bounds.min.y)),
        (dy, f64::from(bounds.max.y) - y0),
    ];
    for (direction, distance) in edges {
        if !clip_edge(direction, distance, &mut enter, &mut exit) {
            return None;
        }
    }
    let start = egui::pos2((x0 + enter * dx) as f32, (y0 + enter * dy) as f32);
    let end = egui::pos2((x0 + exit * dx) as f32, (y0 + exit * dy) as f32);
    if !start.x.is_finite() || !start.y.is_finite() || !end.x.is_finite() || !end.y.is_finite() {
        return None;
    }
    Some((start, end))
}

fn clip_edge(direction: f64, distance: f64, enter: &mut f64, exit: &mut f64) -> bool {
    if !direction.is_finite() || !distance.is_finite() {
        return false;
    }
    if direction == 0.0 {
        return distance >= 0.0;
    }
    let t = distance / direction;
    if !t.is_finite() {
        return false;
    }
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

#[cfg(test)]
mod tests {
    use lascaux_engine::CoverageMask;

    use super::{boundary_edges, marquee_bounds};

    #[test]
    fn marquee_bounds_use_floor_of_the_minimum_and_ceil_of_the_maximum() {
        assert_eq!(marquee_bounds([0.2, 0.2], [1.2, 2.8]), Some((0, 0, 2, 3)));
        assert_eq!(marquee_bounds([2.0, 3.0], [0.5, 1.5]), Some((0, 1, 2, 2)));
        assert_eq!(marquee_bounds([1.2, 1.2], [1.2, 1.2]), Some((1, 1, 1, 1)));
        assert_eq!(marquee_bounds([1.0, 1.0], [1.0, 1.0]), None);
        assert_eq!(
            marquee_bounds([-0.2, -0.2], [0.2, 0.2]),
            Some((-1, -1, 2, 2))
        );
        assert_eq!(marquee_bounds([f32::NAN, 0.0], [1.0, 1.0]), None);
    }

    #[test]
    fn boundary_edges_outline_pixels_with_any_coverage() {
        let mask = CoverageMask::try_from_samples(2, 2, &[1, 0, 0, 0]).unwrap();
        assert_eq!(
            boundary_edges(&mask),
            vec![
                ([0.0, 0.0], [1.0, 0.0]),
                ([0.0, 1.0], [1.0, 1.0]),
                ([0.0, 0.0], [0.0, 1.0]),
                ([1.0, 0.0], [1.0, 1.0]),
            ]
        );
        let empty = CoverageMask::try_from_samples(1, 1, &[0]).unwrap();
        assert!(boundary_edges(&empty).is_empty());
    }

    #[test]
    fn dashes_are_clipped_to_the_visible_rect_and_cannot_stall() {
        use super::{MAX_DASHES, clip_segment, dash_count, next_dash};

        let bounds = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(100.0, 50.0));
        let inside = clip_segment(egui::pos2(10.0, 10.0), egui::pos2(50.0, 10.0), bounds).unwrap();
        assert!((inside.0.x - 10.0).abs() < 1e-3);
        assert!((inside.1.x - 50.0).abs() < 1e-3);

        let crossing =
            clip_segment(egui::pos2(-1000.0, 10.0), egui::pos2(5000.0, 10.0), bounds).unwrap();
        assert!((crossing.0.x - 0.0).abs() < 1e-2);
        assert!((crossing.1.x - 100.0).abs() < 1e-2);
        assert_eq!(dash_count((crossing.1 - crossing.0).length(), 4.0), 25);

        assert!(clip_segment(egui::pos2(-50.0, -50.0), egui::pos2(-10.0, -10.0), bounds).is_none());
        assert!(clip_segment(egui::pos2(f32::NAN, 0.0), egui::pos2(10.0, 10.0), bounds).is_none());
        assert!(
            clip_segment(
                egui::pos2(f32::INFINITY, 0.0),
                egui::pos2(10.0, 10.0),
                bounds
            )
            .is_none()
        );

        let widget = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 600.0));
        let zoomed = clip_segment(egui::pos2(0.0, 10.0), egui::pos2(524_288.0, 10.0), widget)
            .expect("a 4096px edge at 128× zoom clips to the widget");
        assert!((zoomed.1.x - 800.0).abs() < 1.0);
        assert_eq!(dash_count((zoomed.1 - zoomed.0).length(), 4.0), 200);

        let distant =
            clip_segment(egui::pos2(-1.0e10, 25.0), egui::pos2(1.0e10, 25.0), bounds).unwrap();
        assert!((distant.1 - distant.0).length() < 200.0);

        assert_eq!(dash_count(1.0e20, 4.0), MAX_DASHES);
        assert_eq!(next_dash(1.0e20, 4.0, 1.0e21), None);
    }
}
