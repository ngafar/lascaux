use egui::emath::TSTransform;
use egui::{Pos2, Rect, Vec2};
use lascaux_engine::{
    CoverageMask, Document, LayerId, PreviewPatch, Revision, Selection, SelectionMode,
};
use lascaux_studio::DocumentId;

use crate::painting::{BrushSettings, Painting};
use crate::selection::{self, Selecting};

pub(crate) struct PaintInput<'a> {
    pub active: LayerId,
    pub settings: &'a BrushSettings,
    pub painting: &'a mut Painting,
    pub enabled: bool,
    /// The tool the artist is holding. It is shared across documents.
    pub tool: Tool,
    /// When false, this view is drawn and does not take the pointer.
    /// A covered view must not cancel a stroke owned by the view in front.
    pub drive: bool,
    /// A generation held above `active` until the artist applies or discards it.
    pub generation: Option<&'a crate::generate::GenerationOverlay>,
}

pub(crate) struct SelectionInput<'a> {
    pub selection: &'a Selection,
    pub selecting: &'a mut Selecting,
    pub mode: SelectionMode,
}

pub(crate) struct CanvasOutput {
    pub view: Option<View>,
    pub command: Option<lascaux_engine::Command>,
    /// The pointer went down on this canvas, so the world should own a content gesture.
    pub content_pressed: bool,
}

const MIN_DEVICE_PIXELS_PER_DOCUMENT_PIXEL: f32 = 0.01;
const MAX_DEVICE_PIXELS_PER_DOCUMENT_PIXEL: f32 = 128.0;
const ZOOM_STOPS: &[f32] = &[
    MIN_DEVICE_PIXELS_PER_DOCUMENT_PIXEL,
    0.02,
    0.03,
    0.04,
    0.05,
    1.0 / 16.0,
    1.0 / 12.0,
    1.0 / 8.0,
    1.0 / 6.0,
    1.0 / 4.0,
    1.0 / 3.0,
    1.0 / 2.0,
    2.0 / 3.0,
    1.0,
    2.0,
    3.0,
    4.0,
    5.0,
    6.0,
    7.0,
    8.0,
    12.0,
    16.0,
    24.0,
    32.0,
    48.0,
    64.0,
    96.0,
    MAX_DEVICE_PIXELS_PER_DOCUMENT_PIXEL,
];
const CHECKER_CELL_POINTS: f32 = 8.0;
const CHECKER_TEXELS: usize = 2;
const STOP_RELATIVE_SLACK: f32 = 1e-4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Screen {
    pub rect: Rect,
    pub pixels_per_point: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct View {
    zoom: f32,
    document_center: Pos2,
}

impl View {
    pub(crate) fn zoom(self) -> f32 {
        self.zoom
    }

    fn fit(size_px: Vec2, screen: Screen) -> Self {
        let fit = (screen.rect.size() * screen.pixels_per_point / size_px).min_elem();
        let zoom = if fit >= 1.0 { fit.floor() } else { fit };
        Self {
            zoom: clamp_zoom(zoom),
            document_center: (size_px / 2.0).to_pos2(),
        }
    }

    pub fn document_to_screen(self, screen: Screen) -> TSTransform {
        let scale = self.zoom / screen.pixels_per_point;
        let translation = screen.rect.center().to_vec2() - self.document_center.to_vec2() * scale;
        TSTransform::new(translation, scale)
    }

    pub fn screen_to_document(self, screen: Screen) -> TSTransform {
        self.document_to_screen(screen).inverse()
    }

    fn zoom_around(self, screen: Screen, anchor: Pos2, zoom: f32) -> Self {
        let point = self.screen_to_document(screen).mul_pos(anchor);
        let zoom = clamp_zoom(zoom);
        let scale = zoom / screen.pixels_per_point;
        Self {
            zoom,
            document_center: point - (anchor - screen.rect.center()) / scale,
        }
    }

    fn pan(self, screen: Screen, delta: Vec2) -> Self {
        let scale = self.zoom / screen.pixels_per_point;
        Self {
            document_center: self.document_center - delta / scale,
            ..self
        }
    }
}

fn clamp_zoom(zoom: f32) -> f32 {
    if zoom.is_nan() {
        MIN_DEVICE_PIXELS_PER_DOCUMENT_PIXEL
    } else {
        zoom.clamp(
            MIN_DEVICE_PIXELS_PER_DOCUMENT_PIXEL,
            MAX_DEVICE_PIXELS_PER_DOCUMENT_PIXEL,
        )
    }
}

fn stop_above(zoom: f32) -> f32 {
    ZOOM_STOPS
        .iter()
        .copied()
        .find(|&stop| stop > zoom * (1.0 + STOP_RELATIVE_SLACK))
        .unwrap_or(MAX_DEVICE_PIXELS_PER_DOCUMENT_PIXEL)
}

fn stop_below(zoom: f32) -> f32 {
    ZOOM_STOPS
        .iter()
        .copied()
        .rev()
        .find(|&stop| stop < zoom * (1.0 - STOP_RELATIVE_SLACK))
        .unwrap_or(MIN_DEVICE_PIXELS_PER_DOCUMENT_PIXEL)
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(crate) enum Viewport {
    #[default]
    Fit,
    Fixed(View),
}

impl Viewport {
    pub fn view(self, size_px: Vec2, screen: Screen) -> View {
        match self {
            Self::Fit => View::fit(size_px, screen),
            Self::Fixed(view) => view,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Tool {
    #[default]
    Hand,
    Zoom,
    Brush,
    Eraser,
    Marquee,
    Lasso,
}

/// Zoom, pan, and the on-screen texture for one document.
///
/// This is view state. It is not part of the editing session. The texture is
/// keyed by document id and revision, because a new session starts again at
/// revision 0. The current tool is not stored here.
pub(crate) struct Canvas {
    viewport: Viewport,
    screen: Option<Screen>,
    texture: Option<DocumentTexture>,
    /// Composite with a generation preview inserted above its target layer.
    generation_overlay: Option<OverlayTexture>,
    checkerboard: Option<egui::TextureHandle>,
    outline: Option<OutlineCache>,
    changed: bool,
}

struct OutlineCache {
    mask: CoverageMask,
    edges: Vec<([f32; 2], [f32; 2])>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TextureKey {
    document: DocumentId,
    revision: Revision,
}

struct DocumentTexture {
    key: TextureKey,
    /// `handle` shows a stroke preview, not the pixels of `key.revision`.
    preview: bool,
    keep: bool,
    handle: egui::TextureHandle,
}

#[derive(Clone, Copy, PartialEq)]
struct OverlayKey {
    document: DocumentId,
    revision: Revision,
    token: u64,
    opacity_bits: u32,
    stroke: bool,
}

struct OverlayTexture {
    key: OverlayKey,
    handle: egui::TextureHandle,
}

impl Canvas {
    pub fn new() -> Self {
        Self {
            viewport: Viewport::default(),
            screen: None,
            texture: None,
            generation_overlay: None,
            checkerboard: None,
            outline: None,
            changed: false,
        }
    }

    pub(crate) fn export_camera(&self) -> (bool, f32, f32, f32) {
        match self.viewport {
            Viewport::Fit => (true, 1.0, 0.0, 0.0),
            Viewport::Fixed(view) => (
                false,
                view.zoom,
                view.document_center.x,
                view.document_center.y,
            ),
        }
    }

    pub(crate) fn import_camera(&mut self, fit: bool, zoom: f32, center_x: f32, center_y: f32) {
        self.viewport = if fit {
            Viewport::Fit
        } else {
            Viewport::Fixed(View {
                zoom: clamp_zoom(zoom),
                document_center: Pos2::new(center_x, center_y),
            })
        };
        self.changed = false;
    }

    pub(crate) fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// Drops textures for a view that is not on screen. Zoom and pan stay.
    pub fn release_presentation(&mut self) {
        self.texture = None;
        self.generation_overlay = None;
        self.checkerboard = None;
        self.outline = None;
    }

    pub fn fit(&mut self) {
        self.viewport = Viewport::Fit;
        self.changed = true;
    }

    pub fn actual_size(&mut self, width: u32, height: u32) {
        let size = egui::vec2(width as f32, height as f32);
        let document_center = match self.viewport {
            Viewport::Fit => (size / 2.0).to_pos2(),
            Viewport::Fixed(view) => view.document_center,
        };
        self.viewport = Viewport::Fixed(View {
            zoom: 1.0,
            document_center,
        });
        self.changed = true;
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        document_id: DocumentId,
        document: &Document,
        revision: Revision,
        mut paint: PaintInput<'_>,
        mut selection: SelectionInput<'_>,
    ) -> CanvasOutput {
        let (width, height) = (document.width(), document.height());
        let max_side = ui.ctx().input(|input| input.max_texture_side);
        if width as usize > max_side || height as usize > max_side {
            self.texture = None;
            // A view that does not own the pointer must not cancel a stroke
            // or a selection that belongs to another document.
            if paint.drive {
                paint.painting.cancel();
                selection.selecting.cancel();
            }
            ui.label("The document is too large to draw.");
            return CanvasOutput {
                view: None,
                command: None,
                content_pressed: false,
            };
        }

        let rect = ui.available_rect_before_wrap();
        let screen = Screen {
            rect,
            pixels_per_point: ui.ctx().pixels_per_point(),
        };
        self.screen = Some(screen);

        let (space, alt) =
            ui.input(|input| (input.key_down(egui::Key::Space), input.modifiers.alt));
        let space_hand = space && !ui.ctx().egui_wants_keyboard_input();
        let tool =
            if space_hand && !paint.painting.is_drawing() && !selection.selecting.is_gesturing() {
                Tool::Hand
            } else {
                paint.tool
            };
        let sense = match tool {
            Tool::Hand | Tool::Brush | Tool::Eraser | Tool::Marquee | Tool::Lasso => {
                egui::Sense::drag()
            }
            Tool::Zoom => egui::Sense::click(),
        };
        let response = ui.allocate_rect(rect, sense);
        let size = document_size(document);
        let view = if paint.drive {
            self.navigate(&response, tool, alt, screen, size)
        } else {
            self.viewport.view(size, screen)
        };
        if paint.drive {
            let escape = ui.input(|input| input.key_pressed(egui::Key::Escape))
                && !ui.ctx().text_edit_focused();
            if !paint.enabled || escape {
                selection.selecting.cancel();
            } else {
                self.track_selection(&response, tool, &view, screen, &mut selection);
            }
            self.track_stroke(&response, tool, &view, screen, &mut paint);
        }
        let coverage = match selection.selection {
            Selection::Inactive => None,
            Selection::Active(mask) => Some(mask),
        };
        if paint.drive {
            paint.painting.sync(document, coverage);
        }
        let stroke = if paint.drive {
            self.finish_stroke(&response, &mut paint)
        } else {
            None
        };
        let patch = if paint.drive {
            paint.painting.take_patch()
        } else {
            None
        };
        let preview = if paint.drive {
            paint.painting.preview_document()
        } else {
            None
        };
        let options = egui::TextureOptions {
            magnification: egui::TextureFilter::Nearest,
            minification: egui::TextureFilter::Linear,
            ..egui::TextureOptions::NEAREST
        };
        let key = TextureKey {
            document: document_id,
            revision,
        };
        let texture = if let Some(insert) = paint.generation {
            let stroke_live = preview.is_some();
            let source = preview.unwrap_or(document);
            let overlay_key = OverlayKey {
                document: document_id,
                revision,
                token: insert.token,
                opacity_bits: insert.opacity.to_bits(),
                stroke: stroke_live,
            };
            match self.overlay_texture(ui.ctx(), source, insert, overlay_key, options) {
                Some(id) => id,
                None => self
                    .show_document(ui.ctx(), key, document, options)
                    .handle
                    .id(),
            }
        } else {
            self.generation_overlay = None;
            if let Some(preview) = preview {
                self.show_preview(ui.ctx(), key, preview, stroke.is_some(), patch, options)
                    .handle
                    .id()
            } else {
                self.show_document(ui.ctx(), key, document, options)
                    .handle
                    .id()
            }
        };

        let document_rect = view
            .document_to_screen(screen)
            .mul_rect(Rect::from_min_size(Pos2::ZERO, size));
        let visible = document_rect.intersect(rect);
        if visible.is_positive() {
            let from = visible.min - document_rect.min;
            let to = visible.max - document_rect.min;
            let painter = ui.painter_at(rect);
            let checkerboard = self
                .checkerboard
                .get_or_insert_with(|| checkerboard(ui.ctx()));
            let tile = CHECKER_CELL_POINTS * CHECKER_TEXELS as f32;
            let cells = Rect::from_min_max((from / tile).to_pos2(), (to / tile).to_pos2());
            painter.image(checkerboard.id(), visible, cells, egui::Color32::WHITE);
            let uv = Rect::from_min_max(
                (from / document_rect.size()).to_pos2(),
                (to / document_rect.size()).to_pos2(),
            );
            painter.image(texture, visible, uv, egui::Color32::WHITE);
            let edges = self.outline_edges(selection.selection);
            if paint.drive {
                selection::paint_overlay(
                    &painter,
                    view.document_to_screen(screen),
                    screen.pixels_per_point,
                    rect,
                    selection.selecting,
                    edges,
                );
            } else {
                let idle = Selecting::new();
                selection::paint_overlay(
                    &painter,
                    view.document_to_screen(screen),
                    screen.pixels_per_point,
                    rect,
                    &idle,
                    edges,
                );
            }
        }

        let selected = if paint.drive
            && paint.enabled
            && response.drag_stopped_by(egui::PointerButton::Primary)
            && !(ui.input(|input| input.key_pressed(egui::Key::Escape))
                && !ui.ctx().text_edit_focused())
        {
            selection.selecting.end(selection.mode)
        } else {
            None
        };

        if paint.drive && (response.hovered() || response.dragged()) {
            match tool {
                Tool::Brush | Tool::Eraser => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::None);
                    if let Some(pos) = response.hover_pos().or(response.interact_pointer_pos()) {
                        let radius = paint.painting.diameter(*paint.settings) * 0.5 * view.zoom()
                            / screen.pixels_per_point;
                        let radius = radius.max(0.5);
                        if radius >= 1.5 {
                            // Scale with brush size: dark outer + light inner ring.
                            ui.painter().circle_stroke(
                                pos,
                                radius,
                                egui::Stroke::new(1.5, egui::Color32::BLACK),
                            );
                            ui.painter().circle_stroke(
                                pos,
                                radius - 1.0,
                                egui::Stroke::new(1.0, egui::Color32::WHITE),
                            );
                        } else {
                            // Fixed-size contrasting marker: stays visible at
                            // tiny brush sizes where a scaled ring would be
                            // too small to see on either background.
                            ui.painter().circle_stroke(
                                pos,
                                3.0,
                                egui::Stroke::new(1.5, egui::Color32::BLACK),
                            );
                            ui.painter().circle_stroke(
                                pos,
                                2.0,
                                egui::Stroke::new(1.0, egui::Color32::WHITE),
                            );
                        }
                    }
                }
                Tool::Hand if response.dragged() => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                }
                Tool::Hand => ui.ctx().set_cursor_icon(egui::CursorIcon::Grab),
                Tool::Marquee | Tool::Lasso => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair)
                }
                Tool::Zoom if alt => ui.ctx().set_cursor_icon(egui::CursorIcon::ZoomOut),
                Tool::Zoom => ui.ctx().set_cursor_icon(egui::CursorIcon::ZoomIn),
            }
        }

        let content_pressed = paint.drive && response.drag_started_by(egui::PointerButton::Primary);
        CanvasOutput {
            view: Some(view),
            command: stroke.or(selected),
            content_pressed,
        }
    }

    fn outline_edges(&mut self, selection: &Selection) -> &[([f32; 2], [f32; 2])] {
        let Selection::Active(mask) = selection else {
            self.outline = None;
            return &[];
        };
        let cached = matches!(
            &self.outline,
            Some(cached) if cached.mask.shares_allocation(mask)
        );
        if !cached {
            self.outline = Some(OutlineCache {
                edges: selection::boundary_edges(mask),
                mask: mask.clone(),
            });
        }
        self.outline
            .as_ref()
            .map(|cached| cached.edges.as_slice())
            .unwrap_or(&[])
    }

    fn track_selection(
        &self,
        response: &egui::Response,
        tool: Tool,
        view: &View,
        screen: Screen,
        selection: &mut SelectionInput<'_>,
    ) {
        if !selection.selecting.is_gesturing() && !matches!(tool, Tool::Marquee | Tool::Lasso) {
            return;
        }
        let to_document = view.screen_to_document(screen);
        let point_at = |pos: Pos2| {
            let point = to_document.mul_pos(pos);
            [point.x, point.y]
        };
        if response.drag_started_by(egui::PointerButton::Primary)
            && !selection.selecting.is_gesturing()
            && let Some(pos) = response.interact_pointer_pos()
        {
            selection.selecting.begin(tool, point_at(pos));
        }
        if selection.selecting.is_gesturing()
            && response.dragged()
            && let Some(pos) = response.interact_pointer_pos()
        {
            selection.selecting.extend(point_at(pos));
        }
    }

    fn track_stroke(
        &self,
        response: &egui::Response,
        tool: Tool,
        view: &View,
        screen: Screen,
        paint: &mut PaintInput<'_>,
    ) {
        if !paint.enabled {
            paint.painting.cancel();
            return;
        }
        let to_document = view.screen_to_document(screen);
        let point_at = |pos: Pos2| {
            let point = to_document.mul_pos(pos);
            [point.x, point.y]
        };
        if response.drag_started_by(egui::PointerButton::Primary)
            && matches!(tool, Tool::Brush | Tool::Eraser)
            && !paint.painting.is_drawing()
            && let Some(pos) = response.interact_pointer_pos()
        {
            paint
                .painting
                .begin(paint.active, tool, *paint.settings, point_at(pos));
        }
        if paint.painting.is_drawing()
            && response.dragged()
            && let Some(pos) = response.interact_pointer_pos()
        {
            paint.painting.extend(point_at(pos));
        }
    }

    fn overlay_texture(
        &mut self,
        ctx: &egui::Context,
        source: &Document,
        insert: &crate::generate::GenerationOverlay,
        key: OverlayKey,
        options: egui::TextureOptions,
    ) -> Option<egui::TextureId> {
        // A live stroke changes pixels without a new document revision, so that
        // frame always composites. A still preview reuses the texture.
        if !key.stroke
            && let Some(cached) = &self.generation_overlay
            && cached.key == key
        {
            return Some(cached.handle.id());
        }
        let bytes = source
            .composite_with_insert(insert.above, insert.pixels.as_slice(), insert.opacity)
            .ok()?;
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [source.width() as usize, source.height() as usize],
            &bytes,
        );
        if let Some(cached) = &mut self.generation_overlay {
            cached.handle.set(image, options);
            cached.key = key;
            return Some(cached.handle.id());
        }
        let handle = ctx.load_texture("lascaux-generation-overlay", image, options);
        let id = handle.id();
        self.generation_overlay = Some(OverlayTexture { key, handle });
        Some(id)
    }

    fn show_document(
        &mut self,
        ctx: &egui::Context,
        key: TextureKey,
        document: &Document,
        options: egui::TextureOptions,
    ) -> &DocumentTexture {
        if self
            .texture
            .as_ref()
            .is_some_and(|texture| !texture.preview && texture.key == key)
        {
            return self.texture.as_ref().unwrap();
        }
        self.replace_texture(ctx, key, document, false, false, options)
    }

    fn show_preview(
        &mut self,
        ctx: &egui::Context,
        key: TextureKey,
        preview: &Document,
        keep_stroke: bool,
        patch: Option<PreviewPatch>,
        options: egui::TextureOptions,
    ) -> &DocumentTexture {
        let compatible = self.texture.as_ref().is_some_and(|texture| {
            let [width, height] = texture.handle.resolution();
            width == preview.width() as usize
                && height == preview.height() as usize
                && texture.key == key
                && !texture.keep
        });
        if compatible {
            match patch {
                Some(patch) => {
                    let texture = self.texture.as_mut().unwrap();
                    texture.handle.set_partial(
                        [patch.x as usize, patch.y as usize],
                        patch_image(&patch),
                        options,
                    );
                    texture.preview = true;
                    texture.keep = keep_stroke;
                    return self.texture.as_ref().unwrap();
                }
                None if self.texture.as_ref().unwrap().preview => {
                    self.texture.as_mut().unwrap().keep = keep_stroke;
                    return self.texture.as_ref().unwrap();
                }
                None => {}
            }
        }
        self.replace_texture(ctx, key, preview, true, keep_stroke, options)
    }

    fn replace_texture(
        &mut self,
        ctx: &egui::Context,
        key: TextureKey,
        document: &Document,
        preview: bool,
        keep: bool,
        options: egui::TextureOptions,
    ) -> &DocumentTexture {
        let image = document_image(document);
        if let Some(texture) = &mut self.texture {
            texture.handle.set(image, options);
            texture.key = key;
            texture.preview = preview;
            texture.keep = keep;
            return self.texture.as_ref().unwrap();
        }
        self.texture.insert(DocumentTexture {
            key,
            preview,
            keep,
            handle: ctx.load_texture("document", image, options),
        })
    }

    pub(crate) fn accept_stroke(&mut self, before: Revision, after: Revision) {
        let Some(texture) = &mut self.texture else {
            return;
        };
        if !texture.keep {
            return;
        }
        texture.keep = false;
        if texture.preview && texture.key.revision == before && after != before {
            texture.key.revision = after;
            texture.preview = false;
        }
    }

    fn finish_stroke(
        &self,
        response: &egui::Response,
        paint: &mut PaintInput<'_>,
    ) -> Option<lascaux_engine::Command> {
        if response.drag_stopped_by(egui::PointerButton::Primary) {
            paint.painting.end()
        } else {
            None
        }
    }

    fn navigate(
        &mut self,
        response: &egui::Response,
        tool: Tool,
        alt: bool,
        screen: Screen,
        size: Vec2,
    ) -> View {
        let before = self.viewport.view(size, screen);
        let mut view = before;
        match tool {
            Tool::Hand if response.dragged_by(egui::PointerButton::Primary) => {
                view = view.pan(screen, response.drag_delta());
            }
            Tool::Zoom if response.clicked() => {
                if let Some(anchor) = response.interact_pointer_pos() {
                    let zoom = if alt {
                        stop_below(view.zoom)
                    } else {
                        stop_above(view.zoom)
                    };
                    view = view.zoom_around(screen, anchor, zoom);
                }
            }
            Tool::Hand | Tool::Zoom | Tool::Brush | Tool::Eraser | Tool::Marquee | Tool::Lasso => {}
        }
        if let Some(pointer) = response.hover_pos() {
            let speed = response
                .ctx
                .options(|options| options.input_options.scroll_zoom_speed);
            let factor = response
                .ctx
                .input(|input| input.zoom_delta() * (speed * input.smooth_scroll_delta.y).exp());
            if factor != 1.0 {
                view = view.zoom_around(screen, pointer, view.zoom * factor);
            }
        }
        if view != before {
            self.viewport = Viewport::Fixed(view);
            self.changed = true;
        }
        view
    }
}

#[cfg(test)]
impl Canvas {
    pub fn view(&self, width: u32, height: u32) -> Option<View> {
        let size = egui::vec2(width as f32, height as f32);
        self.screen.map(|screen| self.viewport.view(size, screen))
    }

    pub fn screen(&self) -> Option<Screen> {
        self.screen
    }

    pub fn document_texture(&self) -> Option<egui::TextureId> {
        self.texture.as_ref().map(|texture| texture.handle.id())
    }
}

pub(crate) fn zoom_percent(zoom: f32) -> String {
    let text = format!("{:.2}", zoom * 100.0);
    format!("{}%", text.trim_end_matches('0').trim_end_matches('.'))
}

fn document_size(document: &Document) -> Vec2 {
    egui::vec2(document.width() as f32, document.height() as f32)
}

fn document_image(document: &Document) -> egui::ColorImage {
    let size = [document.width() as usize, document.height() as usize];
    egui::ColorImage::from_rgba_unmultiplied(size, &document.composite_rgba8())
}

fn patch_image(patch: &PreviewPatch) -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied(
        [patch.width as usize, patch.height as usize],
        &patch.rgba,
    )
}

fn checkerboard(ctx: &egui::Context) -> egui::TextureHandle {
    let light = egui::Color32::WHITE;
    let dark = egui::Color32::from_gray(204);
    let image = egui::ColorImage::new(
        [CHECKER_TEXELS, CHECKER_TEXELS],
        vec![light, dark, dark, light],
    );
    ctx.load_texture("checkerboard", image, egui::TextureOptions::NEAREST_REPEAT)
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, Rect, pos2, vec2};

    use super::{
        MAX_DEVICE_PIXELS_PER_DOCUMENT_PIXEL, MIN_DEVICE_PIXELS_PER_DOCUMENT_PIXEL, Screen, View,
        stop_above, stop_below, zoom_percent,
    };

    fn assert_within(actual: Pos2, expected: Pos2, tolerance: f32) {
        assert!(
            (actual - expected).length() < tolerance,
            "({}, {}) != ({}, {})",
            actual.x,
            actual.y,
            expected.x,
            expected.y
        );
    }

    fn assert_near(actual: Pos2, expected: Pos2) {
        assert_within(actual, expected, 1e-3);
    }

    fn views() -> Vec<(View, Screen)> {
        let mut views = Vec::new();
        for pixels_per_point in [1.0, 2.0] {
            for zoom in [
                MIN_DEVICE_PIXELS_PER_DOCUMENT_PIXEL,
                0.25,
                1.0,
                3.0,
                MAX_DEVICE_PIXELS_PER_DOCUMENT_PIXEL,
            ] {
                for center in [pos2(0.0, 0.0), pos2(150.5, 80.25), pos2(-40.0, 900.0)] {
                    views.push((
                        View {
                            zoom,
                            document_center: center,
                        },
                        screen((30.0, 20.0), (830.0, 620.0), pixels_per_point),
                    ));
                }
            }
        }
        views
    }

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
            document_center: pos2(10.0, 5.0),
        };
        let one = view.document_to_screen(screen((100.0, 50.0), (300.0, 250.0), 1.0));
        assert_eq!(one.mul_pos(pos2(10.0, 5.0)), pos2(200.0, 150.0));
        assert_eq!(one.mul_pos(pos2(11.0, 5.0)), pos2(202.0, 150.0));

        let two = view.document_to_screen(screen((100.0, 50.0), (300.0, 250.0), 2.0));
        assert_eq!(two.mul_pos(pos2(10.0, 5.0)), pos2(200.0, 150.0));
        assert_eq!(two.mul_pos(pos2(11.0, 5.0)), pos2(201.0, 150.0));
    }

    #[test]
    fn screen_to_document_undoes_document_to_screen() {
        for (view, screen) in views() {
            let to_screen = view.document_to_screen(screen);
            let to_document = view.screen_to_document(screen);
            let tolerance = 1e-3 * to_document.scaling.max(1.0);
            for point in [pos2(0.0, 0.0), pos2(3.5, 7.25), pos2(1200.0, 800.0)] {
                assert_within(
                    to_document.mul_pos(to_screen.mul_pos(point)),
                    point,
                    tolerance,
                );
            }
        }
    }

    #[test]
    fn zoom_around_keeps_the_anchored_document_point_still() {
        for (view, screen) in views() {
            let anchor = pos2(97.0, 431.5);
            let under = view.screen_to_document(screen).mul_pos(anchor);
            for (requested, expected) in [
                (0.5, 0.5),
                (7.0, 7.0),
                (0.001, MIN_DEVICE_PIXELS_PER_DOCUMENT_PIXEL),
                (1000.0, MAX_DEVICE_PIXELS_PER_DOCUMENT_PIXEL),
                (f32::NAN, MIN_DEVICE_PIXELS_PER_DOCUMENT_PIXEL),
            ] {
                let zoomed = view.zoom_around(screen, anchor, requested);
                assert_eq!(zoomed.zoom(), expected);
                assert_near(zoomed.document_to_screen(screen).mul_pos(under), anchor);
            }
        }
    }

    #[test]
    fn pan_moves_every_document_point_by_the_delta() {
        for (view, screen) in views() {
            let delta = vec2(-37.0, 12.5);
            let panned = view.pan(screen, delta);
            assert_eq!(panned.zoom(), view.zoom());
            for point in [pos2(0.0, 0.0), pos2(3.5, 7.25), pos2(1200.0, 800.0)] {
                let before = view.document_to_screen(screen).mul_pos(point);
                assert_near(
                    panned.document_to_screen(screen).mul_pos(point),
                    before + delta,
                );
            }
        }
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
        assert_eq!(
            View::fit(vec2(1.0, 1.0), huge).zoom,
            MAX_DEVICE_PIXELS_PER_DOCUMENT_PIXEL
        );

        let empty = screen((5.0, 5.0), (5.0, 5.0), 1.0);
        assert_eq!(
            View::fit(vec2(300.0, 200.0), empty).zoom,
            MIN_DEVICE_PIXELS_PER_DOCUMENT_PIXEL
        );
    }

    #[test]
    fn zoom_stops_step_from_on_and_between_stops() {
        assert_eq!(stop_above(1.0), 2.0);
        assert_eq!(stop_below(1.0), 2.0 / 3.0);
        assert_eq!(stop_above(1.0 / 3.0), 1.0 / 2.0);
        assert_eq!(stop_below(1.0 / 3.0), 1.0 / 4.0);
        assert_eq!(stop_above(0.333_333_3), 1.0 / 2.0);

        assert_eq!(stop_above(9.5), 12.0);
        assert_eq!(stop_below(9.5), 8.0);
        assert_eq!(stop_above(0.07), 1.0 / 12.0);
        assert_eq!(stop_below(0.07), 1.0 / 16.0);
    }

    #[test]
    fn zoom_stops_saturate_at_the_limits() {
        assert_eq!(
            stop_above(MAX_DEVICE_PIXELS_PER_DOCUMENT_PIXEL),
            MAX_DEVICE_PIXELS_PER_DOCUMENT_PIXEL
        );
        assert_eq!(stop_above(100.0), MAX_DEVICE_PIXELS_PER_DOCUMENT_PIXEL);
        assert_eq!(
            stop_below(MIN_DEVICE_PIXELS_PER_DOCUMENT_PIXEL),
            MIN_DEVICE_PIXELS_PER_DOCUMENT_PIXEL
        );
        assert_eq!(stop_below(0.015), MIN_DEVICE_PIXELS_PER_DOCUMENT_PIXEL);
        assert_eq!(stop_below(MAX_DEVICE_PIXELS_PER_DOCUMENT_PIXEL), 96.0);
        assert_eq!(stop_above(MIN_DEVICE_PIXELS_PER_DOCUMENT_PIXEL), 0.02);
    }

    #[test]
    fn status_shows_the_zoom_as_a_short_percent() {
        assert_eq!(zoom_percent(1.0), "100%");
        assert_eq!(zoom_percent(1.0 / 3.0), "33.33%");
        assert_eq!(zoom_percent(12.5), "1250%");
        assert_eq!(zoom_percent(1.0 / 16.0), "6.25%");
        assert_eq!(zoom_percent(MIN_DEVICE_PIXELS_PER_DOCUMENT_PIXEL), "1%");
    }
}
