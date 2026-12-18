//! Draws the workspace from [`World`] state.
//!
//! egui supplies the widgets and the pixels. The world keeps the frames, the
//! stack, the focus, and the gesture. A title drag moves the window. A canvas
//! drag pans, zooms, or paints. An edge drag resizes the window. None of those
//! is Image → Resize, and closing a view is not closing the document.

use lascaux_studio::{GestureKind, ObjectId, ObjectRole, ResizeEdge, TITLE_BAR, WorldPoint};

use super::LascauxApp;

const EDGE: f32 = 6.0;
const CONTROL: f32 = 22.0;

pub(crate) fn show(app: &mut LascauxApp, ui: &mut egui::Ui) {
    let workspace = ui.available_rect_before_wrap();
    app.workspace_origin = workspace.min;
    let bounds = lascaux_studio::WorldRect::new(0.0, 0.0, workspace.width(), workspace.height());
    if app.arranged {
        app.world.set_bounds(bounds);
    } else {
        app.world.set_bounds(bounds);
        app.world.reset_layout();
        let _ = app.world.take_changed();
        app.arranged = true;
    }
    // Menus, popups, and windows such as Generate live on other egui layers.
    // A press they already own must not raise or focus a window underneath.
    if ui.input(|input| input.pointer.primary_pressed())
        && !app.workspace_locked()
        && !overlay_owns_pointer(ui)
    {
        app.world.end_gesture();
        if let Some(pos) = ui.input(|input| input.pointer.interact_pos()) {
            let point = to_world(workspace.min, pos);
            if let Some(id) = app.world.hit(point) {
                app.focus_object(id);
            }
        }
    }
    app.sync_focus();
    app.sync_presentation();

    if !app.world.has_drawn_artwork() {
        ui.painter().text(
            workspace.center(),
            egui::Align2::CENTER_CENTER,
            "No artwork in front",
            egui::FontId::proportional(14.0),
            egui::Color32::from_gray(160),
        );
    }

    let stack = app.world.stack();
    for id in stack {
        if app.world.is_visible(id) {
            show_object(app, ui, id, workspace.min);
        }
    }
    if ui.input(|input| !input.pointer.any_down()) {
        app.world.end_gesture();
    }
    app.sync_focus();
}

fn show_object(app: &mut LascauxApp, ui: &mut egui::Ui, id: ObjectId, origin: egui::Pos2) {
    let Some(frame) = app.world.frame(id) else {
        return;
    };
    let Some(role) = app.world.role(id) else {
        return;
    };
    if !frame_meets_workspace(frame, app.world.bounds()) {
        return;
    }
    let rect = to_screen(origin, frame);
    let focused = app.world.focused() == Some(id);
    let stroke = if focused {
        egui::Stroke::new(1.0, egui::Color32::from_rgb(120, 160, 220))
    } else {
        egui::Stroke::new(1.0, egui::Color32::from_gray(70))
    };
    let visible = rect.intersect(ui.clip_rect());
    if !visible.is_positive() {
        return;
    }
    ui.painter().with_clip_rect(visible).rect(
        rect,
        4.0,
        egui::Color32::from_gray(36),
        stroke,
        egui::StrokeKind::Inside,
    );

    // Registered back to front: the sink blocks a window underneath, then the
    // content, then the title and the edges, which win where they overlap.
    let _sink = ui.interact(
        rect,
        ui.scope_id().with(("lascaux-sink", id.raw())),
        egui::Sense::click_and_drag(),
    );

    let title =
        egui::Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.top() + TITLE_BAR));
    let controls = if role == ObjectRole::Artwork {
        2.0
    } else {
        1.0
    };
    let close = egui::Rect::from_min_size(
        egui::pos2(rect.right() - CONTROL - 4.0, rect.top() + 3.0),
        egui::vec2(CONTROL, CONTROL),
    );
    let maximize = egui::Rect::from_min_size(
        close.min - egui::vec2(CONTROL + 2.0, 0.0),
        egui::vec2(CONTROL, CONTROL),
    );
    let title_drag = egui::Rect::from_min_max(
        title.min,
        egui::pos2(rect.right() - controls * (CONTROL + 4.0), title.bottom()),
    );
    let body = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 4.0, title.bottom()),
        egui::pos2(rect.right() - 4.0, rect.bottom() - 4.0),
    );

    match role {
        ObjectRole::Toolbar => {
            show_contents(ui, id, body, |ui| super::toolbar::show(app, ui));
        }
        ObjectRole::ToolOptions => {
            show_contents(ui, id, body, |ui| super::options::show(app, ui));
        }
        ObjectRole::Layers => {
            show_contents(ui, id, body, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("layers")
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width());
                        super::panels::properties(ui, app);
                    });
            });
        }
        ObjectRole::Artwork => {
            if let Some(view) = app.world.view_of(id) {
                let drive = drives(app, id, origin, ui);
                show_contents(ui, id, body, |ui| {
                    super::panels::artwork(ui, app, view, body, origin, drive);
                });
            }
        }
    }

    let title_response = ui.interact(
        title_drag,
        ui.scope_id().with(("lascaux-title", id.raw())),
        egui::Sense::drag(),
    );
    if title_response.drag_started() && !app.workspace_locked() {
        app.focus_object(id);
        if let Some(pos) = title_response.interact_pointer_pos() {
            let _ = app
                .world
                .begin_gesture(id, GestureKind::Move, to_world(origin, pos));
        }
    }
    if title_response.dragged()
        && app
            .world
            .gesture()
            .is_some_and(|gesture| gesture.object == id && gesture.kind == GestureKind::Move)
        && let Some(pos) = ui.input(|input| input.pointer.interact_pos())
    {
        let _ = app.world.update_gesture(to_world(origin, pos));
    }
    paint_title(ui, title_drag, &title_for(app, id, role));

    if role == ObjectRole::Artwork {
        let button = ui.interact(
            maximize,
            ui.scope_id().with(("lascaux-max", id.raw())),
            egui::Sense::click(),
        );
        paint_control(
            ui,
            maximize,
            if app.world.is_maximized(id) {
                "▣"
            } else {
                "□"
            },
        );
        if button.clicked() {
            app.maximize_artwork();
        }
        button.on_hover_text("Maximize artwork");
    }

    let close_button = ui.interact(
        close,
        ui.scope_id().with(("lascaux-close", id.raw())),
        egui::Sense::click(),
    );
    paint_control(ui, close, "×");
    if close_button.clicked() && !app.workspace_locked() {
        match role {
            ObjectRole::Artwork => {
                if let Some(view) = app.world.view_of(id) {
                    app.close_view(view);
                }
            }
            ObjectRole::Toolbar | ObjectRole::ToolOptions | ObjectRole::Layers => {
                let _ = app.world.set_visible(id, false);
                app.sync_focus();
            }
        }
    }
    close_button.on_hover_text(match role {
        ObjectRole::Artwork => "Close view",
        _ => "Hide",
    });

    resize_handles(app, ui, id, rect, origin);
}

fn resize_handles(
    app: &mut LascauxApp,
    ui: &mut egui::Ui,
    id: ObjectId,
    rect: egui::Rect,
    origin: egui::Pos2,
) {
    let handles = [
        (
            ResizeEdge::NorthWest,
            corner(rect.left_top()),
            egui::CursorIcon::ResizeNwSe,
        ),
        (
            ResizeEdge::NorthEast,
            corner(rect.right_top()),
            egui::CursorIcon::ResizeNeSw,
        ),
        (
            ResizeEdge::SouthWest,
            corner(rect.left_bottom()),
            egui::CursorIcon::ResizeNeSw,
        ),
        (
            ResizeEdge::SouthEast,
            corner(rect.right_bottom()),
            egui::CursorIcon::ResizeNwSe,
        ),
        (
            ResizeEdge::North,
            egui::Rect::from_min_max(
                rect.left_top() + egui::vec2(EDGE, 0.0),
                egui::pos2(rect.right() - EDGE, rect.top() + EDGE),
            ),
            egui::CursorIcon::ResizeVertical,
        ),
        (
            ResizeEdge::South,
            egui::Rect::from_min_max(
                egui::pos2(rect.left() + EDGE, rect.bottom() - EDGE),
                rect.right_bottom() - egui::vec2(EDGE, 0.0),
            ),
            egui::CursorIcon::ResizeVertical,
        ),
        (
            ResizeEdge::West,
            egui::Rect::from_min_max(
                rect.left_top() + egui::vec2(0.0, EDGE),
                egui::pos2(rect.left() + EDGE, rect.bottom() - EDGE),
            ),
            egui::CursorIcon::ResizeHorizontal,
        ),
        (
            ResizeEdge::East,
            egui::Rect::from_min_max(
                egui::pos2(rect.right() - EDGE, rect.top() + EDGE),
                rect.right_bottom() - egui::vec2(0.0, EDGE),
            ),
            egui::CursorIcon::ResizeHorizontal,
        ),
    ];
    for (edge, handle, cursor) in handles {
        let response = ui.interact(
            handle,
            ui.scope_id()
                .with(("lascaux-resize", id.raw(), edge_name(edge))),
            egui::Sense::drag(),
        );
        if response.hovered() || response.dragged() {
            ui.ctx().set_cursor_icon(cursor);
        }
        if response.drag_started() && !app.workspace_locked() {
            app.focus_object(id);
            if let Some(pos) = response.interact_pointer_pos() {
                let _ =
                    app.world
                        .begin_gesture(id, GestureKind::Resize(edge), to_world(origin, pos));
            }
        }
        if response.dragged()
            && app.world.gesture().is_some_and(|gesture| {
                gesture.object == id && gesture.kind == GestureKind::Resize(edge)
            })
            && let Some(pos) = ui.input(|input| input.pointer.interact_pos())
        {
            let _ = app.world.update_gesture(to_world(origin, pos));
        }
    }
}

fn drives(app: &LascauxApp, object: ObjectId, origin: egui::Pos2, ui: &egui::Ui) -> bool {
    let owns_content = app
        .world
        .gesture()
        .is_some_and(|gesture| gesture.kind == GestureKind::Content && gesture.object == object);
    // An overlay or a modal keeps the in-progress stroke with its owner.
    // It does not hand the pointer to whatever window is underneath.
    if app.workspace_locked() || overlay_owns_pointer(ui) {
        return owns_content;
    }
    match app.world.gesture() {
        Some(_) => owns_content,
        None => match ui
            .input(|input| input.pointer.interact_pos())
            .map(|pos| to_world(origin, pos))
        {
            Some(point) => app.world.hit(point) == Some(object),
            None => app.world.focused() == Some(object),
        },
    }
}

/// True when the pointer is over an egui layer other than this workspace.
///
/// That includes the menu bar, popup menus, the color picker, and the
/// Generate window. The world only hit-tests its own rectangles, so this
/// check is what stops a click on those surfaces from focusing a painting
/// underneath.
fn overlay_owns_pointer(ui: &egui::Ui) -> bool {
    let Some(pos) = ui.input(|input| input.pointer.interact_pos()) else {
        return false;
    };
    match ui.ctx().layer_id_at(pos) {
        Some(layer) => layer != ui.layer_id(),
        None => false,
    }
}

/// Lay out `body` at its real size, and clip paint and input to the workspace.
///
/// The clip is not the layout rect. A window that hangs off the workspace
/// keeps its content where it was; only the part outside is hidden.
///
/// `id` is the window's egui scope. Sibling windows otherwise share the parent
/// scope, so two default scroll areas persist under one id.
fn show_contents(
    ui: &mut egui::Ui,
    id: ObjectId,
    body: egui::Rect,
    add: impl FnOnce(&mut egui::Ui),
) {
    let clip = ui.clip_rect().intersect(body);
    if !clip.is_positive() {
        return;
    }
    // The scope id is explicit so a widget keeps its id when this window is
    // raised and drawn later in the frame. An id salt would mix in how many
    // widgets the frame had already allocated, and egui would read the press
    // as landing on a widget that no longer exists.
    ui.scope_builder(
        egui::UiBuilder::new()
            .scope_id(egui::Id::unique(("lascaux-panel", id.raw())))
            .max_rect(body),
        |ui| {
            ui.shrink_clip_rect(clip);
            add(ui);
        },
    );
}

fn title_for(app: &LascauxApp, id: ObjectId, role: ObjectRole) -> String {
    match role {
        ObjectRole::Toolbar => "Tools".to_string(),
        ObjectRole::ToolOptions => "Tool".to_string(),
        ObjectRole::Layers => "Layers".to_string(),
        ObjectRole::Artwork => app
            .studio
            .documents()
            .find(|document| app.world.artwork_for(*document) == Some(id))
            .map(|document| app.document_title(document))
            .unwrap_or_else(|| "Artwork".to_string()),
    }
}

fn paint_title(ui: &egui::Ui, rect: egui::Rect, title: &str) {
    let text = rect.shrink2(egui::vec2(8.0, 0.0));
    ui.painter().with_clip_rect(text).text(
        text.left_center(),
        egui::Align2::LEFT_CENTER,
        title,
        egui::FontId::proportional(13.0),
        ui.visuals().text_color(),
    );
}

fn paint_control(ui: &egui::Ui, rect: egui::Rect, label: &str) {
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(14.0),
        ui.visuals().text_color(),
    );
}

fn corner(center: egui::Pos2) -> egui::Rect {
    egui::Rect::from_center_size(center, egui::vec2(EDGE * 2.0, EDGE * 2.0))
}

fn frame_meets_workspace(
    frame: lascaux_studio::WorldRect,
    bounds: lascaux_studio::WorldRect,
) -> bool {
    frame.intersects(bounds)
}

fn to_screen(origin: egui::Pos2, frame: lascaux_studio::WorldRect) -> egui::Rect {
    egui::Rect::from_min_size(
        origin + egui::vec2(frame.x, frame.y),
        egui::vec2(frame.width, frame.height),
    )
}

fn to_world(origin: egui::Pos2, pos: egui::Pos2) -> WorldPoint {
    WorldPoint {
        x: pos.x - origin.x,
        y: pos.y - origin.y,
    }
}

fn edge_name(edge: ResizeEdge) -> &'static str {
    match edge {
        ResizeEdge::North => "n",
        ResizeEdge::South => "s",
        ResizeEdge::East => "e",
        ResizeEdge::West => "w",
        ResizeEdge::NorthEast => "ne",
        ResizeEdge::NorthWest => "nw",
        ResizeEdge::SouthEast => "se",
        ResizeEdge::SouthWest => "sw",
    }
}
