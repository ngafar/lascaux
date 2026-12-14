use super::LascauxApp;
use super::canvas::{CanvasOutput, PaintInput, SelectionInput, View, zoom_percent};
use super::painting::BrushSettings;

const RGBA8: &str = "8-bit RGBA";

pub(crate) fn properties(ui: &mut egui::Ui, app: &mut LascauxApp) {
    ui.take_available_width();
    if app.document_id.is_none() {
        ui.label("No open document");
        return;
    }
    let marker = if app.unsaved() { "*" } else { "" };
    ui.label(format!("{}{marker}", app.file_name()));
    let document = app.session().document();
    ui.label(format!("{} × {}", document.width(), document.height()));
    ui.label(RGBA8);
    ui.separator();
    super::layers::show(ui, app);
}

pub(crate) fn center(ui: &mut egui::Ui, app: &mut LascauxApp) {
    if app.document_id.is_none() {
        ui.label("No open document");
        if !app.status().is_empty() {
            ui.label(app.status());
        }
        return;
    }
    let available = ui.available_rect_before_wrap();
    let line = ui.text_style_height(&egui::TextStyle::Body);
    let (canvas_rect, status_rect) = available.split_top_bottom_at_y(available.bottom() - line);
    let revision = app.session().revision();
    let active = app.active();
    let enabled = matches!(app.modal, super::Modal::None);
    let settings = app.brush;
    let CanvasOutput { view, command } =
        paint_canvas(ui, canvas_rect, app, revision, active, enabled, &settings);
    if let Some(command) = command {
        app.execute(command);
        let after = app.session().revision();
        app.view_mut().accept_stroke(revision, after);
    }
    let (width, height) = {
        let document = app.session().document();
        (document.width(), document.height())
    };
    let status_text = app.status().to_string();
    status(ui, status_rect, view, width, height, &status_text);
}

fn paint_canvas(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    app: &mut LascauxApp,
    revision: lascaux_engine::Revision,
    active: lascaux_engine::LayerId,
    enabled: bool,
    settings: &BrushSettings,
) -> CanvasOutput {
    let mode = app.selection_mode;
    let tool = app.tool();
    let document_id = app.document_id.expect("a document is open");
    let super::LascauxApp {
        studio,
        views,
        painting,
        selecting,
        ..
    } = app;
    let session = studio
        .session(document_id)
        .expect("the window document is open");
    let canvas = views
        .get_mut(&document_id)
        .expect("an open document keeps its view");
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        canvas.show(
            ui,
            document_id,
            session.document(),
            revision,
            PaintInput {
                active,
                settings,
                painting,
                enabled,
                tool,
            },
            SelectionInput {
                selection: session.selection(),
                selecting,
                mode,
            },
        )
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
