use egui::emath::TSTransform;
use egui::{Pos2, Rect, Vec2};
use lascaux_engine::{Document, Revision};

/// Zoom limits in device pixels per document pixel.
const MIN_ZOOM: f32 = 0.01;
const MAX_ZOOM: f32 = 128.0;

/// The canvas area for one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Screen {
    pub rect: Rect,
    pub pixels_per_point: f32,
}

/// `zoom` device pixels per document pixel, with document point `center` at the middle of the canvas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct View {
    zoom: f32,
    center: Pos2,
}

impl View {
    /// The whole document, centered, at the largest zoom that fits. A whole number when that is at least 100%.
    ///
    /// `document` is the document size in pixels.
    fn fit(document: Vec2, screen: Screen) -> Self {
        let fit = (screen.rect.size() * screen.pixels_per_point / document).min_elem();
        let zoom = if fit >= 1.0 { fit.floor() } else { fit };
        Self {
            zoom: clamp_zoom(zoom),
            center: (document / 2.0).to_pos2(),
        }
    }

    /// Document pixels → screen points.
    pub fn document_to_screen(self, screen: Screen) -> TSTransform {
        let scale = self.zoom / screen.pixels_per_point;
        let translation = screen.rect.center().to_vec2() - self.center.to_vec2() * scale;
        TSTransform::new(translation, scale)
    }
}

fn clamp_zoom(zoom: f32) -> f32 {
    if zoom.is_nan() {
        MIN_ZOOM
    } else {
        zoom.clamp(MIN_ZOOM, MAX_ZOOM)
    }
}

/// The cached texture for the canvas area.
pub(crate) struct Canvas {
    texture: Option<DocumentTexture>,
}

/// The uploaded image of the document at `revision`.
struct DocumentTexture {
    revision: Revision,
    handle: egui::TextureHandle,
}

impl Canvas {
    pub fn new() -> Self {
        Self { texture: None }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, document: &Document, revision: Revision) {
        let (width, height) = (document.width(), document.height());
        let max_side = ui.ctx().input(|input| input.max_texture_side);
        if width as usize > max_side || height as usize > max_side {
            self.texture = None;
            ui.label("The document is too large to draw.");
            return;
        }

        let options = egui::TextureOptions {
            magnification: egui::TextureFilter::Nearest,
            minification: egui::TextureFilter::Linear,
            ..egui::TextureOptions::NEAREST
        };
        let texture = match &mut self.texture {
            Some(texture) if texture.revision == revision => texture,
            Some(texture) => {
                texture.handle.set(document_image(document), options);
                texture.revision = revision;
                texture
            }
            None => self.texture.insert(DocumentTexture {
                revision,
                handle: ui
                    .ctx()
                    .load_texture("document", document_image(document), options),
            }),
        };

        let rect = ui.available_rect_before_wrap();
        let screen = Screen {
            rect,
            pixels_per_point: ui.ctx().pixels_per_point(),
        };
        ui.allocate_rect(rect, egui::Sense::hover());
        let size = document_size(document);
        let view = View::fit(size, screen);

        let document_rect = view
            .document_to_screen(screen)
            .mul_rect(Rect::from_min_size(Pos2::ZERO, size));
        let visible = document_rect.intersect(rect);
        if !visible.is_positive() {
            return;
        }
        let from = visible.min - document_rect.min;
        let to = visible.max - document_rect.min;
        let uv = Rect::from_min_max(
            (from / document_rect.size()).to_pos2(),
            (to / document_rect.size()).to_pos2(),
        );
        ui.painter_at(rect)
            .image(texture.handle.id(), visible, uv, egui::Color32::WHITE);
    }
}

fn document_size(document: &Document) -> Vec2 {
    egui::vec2(document.width() as f32, document.height() as f32)
}

fn document_image(document: &Document) -> egui::ColorImage {
    let size = [document.width() as usize, document.height() as usize];
    egui::ColorImage::from_rgba_unmultiplied(size, &document.composite_rgba8())
}

#[cfg(test)]
mod tests {
    use egui::{Rect, pos2, vec2};

    use super::{MAX_ZOOM, MIN_ZOOM, Screen, View};

    fn screen(min: (f32, f32), max: (f32, f32), pixels_per_point: f32) -> Screen {
        Screen {
            rect: Rect::from_min_max(pos2(min.0, min.1), pos2(max.0, max.1)),
            pixels_per_point,
        }
    }

    #[test]
    fn document_to_screen_scales_by_device_pixels_around_the_center() {
        let view = View {
            zoom: 2.0,
            center: pos2(10.0, 5.0),
        };
        let one = view.document_to_screen(screen((100.0, 50.0), (300.0, 250.0), 1.0));
        assert_eq!(one.mul_pos(pos2(10.0, 5.0)), pos2(200.0, 150.0));
        assert_eq!(one.mul_pos(pos2(11.0, 5.0)), pos2(202.0, 150.0));

        let two = view.document_to_screen(screen((100.0, 50.0), (300.0, 250.0), 2.0));
        assert_eq!(two.mul_pos(pos2(10.0, 5.0)), pos2(200.0, 150.0));
        assert_eq!(two.mul_pos(pos2(11.0, 5.0)), pos2(201.0, 150.0));
    }

    #[test]
    fn fit_centers_the_whole_document() {
        let canvas = screen((20.0, 10.0), (1020.0, 810.0), 1.0);
        let view = View::fit(vec2(300.0, 200.0), canvas);
        let placed = view
            .document_to_screen(canvas)
            .mul_rect(Rect::from_min_max(pos2(0.0, 0.0), pos2(300.0, 200.0)));
        assert_eq!(placed.center(), canvas.rect.center());
        assert!(canvas.rect.contains_rect(placed), "{placed:?}");
    }

    #[test]
    fn fit_is_a_whole_number_at_or_above_one_hundred_percent() {
        let view = View::fit(vec2(4.0, 4.0), screen((0.0, 0.0), (450.0, 302.0), 1.0));
        assert_eq!(view.zoom, 75.0);
    }

    #[test]
    fn fit_below_one_hundred_percent_fills_the_tighter_side() {
        let canvas = screen((0.0, 0.0), (1000.0, 800.0), 1.0);
        let view = View::fit(vec2(3000.0, 2000.0), canvas);
        assert_eq!(view.zoom, 1000.0 / 3000.0);
    }

    #[test]
    fn fit_counts_device_pixels() {
        let canvas = screen((0.0, 0.0), (1000.0, 800.0), 2.0);
        let view = View::fit(vec2(3000.0, 2000.0), canvas);
        assert_eq!(view.zoom, 2000.0 / 3000.0);
        let placed = view
            .document_to_screen(canvas)
            .mul_rect(Rect::from_min_max(pos2(0.0, 0.0), pos2(3000.0, 2000.0)));
        assert!((placed.width() - 1000.0).abs() < 1e-3, "{placed:?}");
    }

    #[test]
    fn fit_stays_within_the_zoom_limits() {
        let huge = screen((0.0, 0.0), (10_000.0, 10_000.0), 1.0);
        assert_eq!(View::fit(vec2(1.0, 1.0), huge).zoom, MAX_ZOOM);

        let empty = screen((5.0, 5.0), (5.0, 5.0), 1.0);
        assert_eq!(View::fit(vec2(300.0, 200.0), empty).zoom, MIN_ZOOM);
    }
}
