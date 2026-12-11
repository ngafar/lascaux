use lascaux_engine::{Document, Revision};

use super::LascauxApp;
use super::canvas::{Canvas, View, zoom_percent};

const RGBA8: &str = "8-bit RGBA";

pub(crate) fn properties(ui: &mut egui::Ui, app: &LascauxApp) {
    // The panel stores last frame's content width. Fill it, or the column
    // shrinks from its default to the label width.
    ui.set_min_width(ui.available_width());
    let marker = if app.unsaved() { "*" } else { "" };
    ui.label(format!("{}{marker}", app.file_name));
    let document = app.session.document();
    ui.label(format!("{} × {}", document.width(), document.height()));
    ui.label(RGBA8);
}

pub(crate) fn center(ui: &mut egui::Ui, app: &mut LascauxApp) {
    let available = ui.available_rect_before_wrap();
    let line = ui.text_style_height(&egui::TextStyle::Body);
    let (canvas_rect, status_rect) = available.split_top_bottom_at_y(available.bottom() - line);
    let revision = app.session.revision();
    let view = paint_canvas(
        ui,
        canvas_rect,
        &mut app.canvas,
        app.session.document(),
        revision,
    );
    let (width, height) = {
        let document = app.session.document();
        (document.width(), document.height())
    };
    status(ui, status_rect, view, width, height, &app.status);
}

fn paint_canvas(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    canvas: &mut Canvas,
    document: &Document,
    revision: Revision,
) -> Option<View> {
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        canvas.show(ui, document, revision)
    })
    .inner
}

fn status(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    view: Option<View>,
    width: u32,
    height: u32,
    message: &str,
) {
    let detail = match view {
        Some(view) => format!(
            "{}   {width} × {height} px   {RGBA8}",
            zoom_percent(view.zoom())
        ),
        None => format!("{width} × {height} px   {RGBA8}"),
    };
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        egui::Sides::new().height(rect.height()).show(
            ui,
            |ui| {
                if !message.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, message);
                }
            },
            |ui| {
                ui.label(detail);
            },
        );
    });
}
