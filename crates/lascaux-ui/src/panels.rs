use lascaux_studio::{GestureKind, ViewId, WorldPoint};

use super::LascauxApp;
use super::canvas::{CanvasOutput, PaintInput, SelectionInput, View, zoom_percent};

const RGBA8: &str = "8-bit RGBA";

pub(crate) fn properties(ui: &mut egui::Ui, app: &mut LascauxApp) {
    ui.take_available_width();
    if app.document_id.is_none() {
        ui.label("No artwork in front");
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

/// The painting inside one artwork window. `drive` is true when this view owns
/// the pointer. A window underneath is drawn and does not take the stroke.
pub(crate) fn artwork(
    ui: &mut egui::Ui,
    app: &mut LascauxApp,
    view_id: ViewId,
    rect: egui::Rect,
    origin: egui::Pos2,
    drive: bool,
) {
    let Some(document_id) = app.world.document_for_view(view_id) else {
        return;
    };
    let Some(object) = app.world.object_for_view(view_id) else {
        return;
    };
    if !app.studio.is_open(document_id) || rect.width() < 1.0 || rect.height() < 1.0 {
        return;
    }
    let line = ui.text_style_height(&egui::TextStyle::Body);
    let (canvas_rect, status_rect) = rect.split_top_bottom_at_y(rect.bottom() - line);
    let revision = app
        .studio
        .session(document_id)
        .expect("the artwork document is open")
        .revision();
    let CanvasOutput {
        view,
        command,
        content_pressed,
    } = paint_canvas(ui, canvas_rect, app, view_id, document_id, drive);
    if content_pressed && let Some(pos) = ui.input(|input| input.pointer.interact_pos()) {
        let _ = app.world.begin_gesture(
            object,
            GestureKind::Content,
            WorldPoint {
                x: pos.x - origin.x,
                y: pos.y - origin.y,
            },
        );
    }
    if let Some(command) = command {
        app.execute_for(document_id, command);
        let after = app
            .studio
            .session(document_id)
            .map(|session| session.revision())
            .unwrap_or(revision);
        if let Some(canvas) = app.views.get_mut(&view_id) {
            canvas.accept_stroke(revision, after);
        }
    }
    let (width, height) = {
        let document = app
            .studio
            .session(document_id)
            .expect("the artwork document is open")
            .document();
        (document.width(), document.height())
    };
    let status_text = app
        .contexts
        .get(&document_id)
        .map(|context| context.status.clone())
        .unwrap_or_default();
    status(ui, status_rect, view, width, height, &status_text);
}

fn paint_canvas(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    app: &mut LascauxApp,
    view_id: ViewId,
    document_id: super::DocumentId,
    drive: bool,
) -> CanvasOutput {
    let mode = app.selection_mode;
    let tool = app.tool();
    let revision = app
        .studio
        .session(document_id)
        .expect("the artwork document is open")
        .revision();
    let active = app
        .contexts
        .get(&document_id)
        .expect("an open document keeps its context")
        .active;
    let enabled = matches!(app.modal, super::Modal::None);
    let insert = app.canvas_overlay(document_id);
    let settings = app.brush;
    let super::LascauxApp {
        studio,
        views,
        painting,
        selecting,
        ..
    } = app;
    let session = studio
        .session(document_id)
        .expect("the artwork document is open");
    let Some(canvas) = views.get_mut(&view_id) else {
        return CanvasOutput {
            view: None,
            command: None,
            content_pressed: false,
        };
    };
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        canvas.show(
            ui,
            document_id,
            session.document(),
            revision,
            PaintInput {
                active,
                settings: &settings,
                painting,
                enabled,
                tool,
                drive,
                generation: insert.as_ref(),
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
