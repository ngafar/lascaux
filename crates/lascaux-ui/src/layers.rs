use lascaux_engine::LayerId;

use super::LascauxApp;

struct LayerRow {
    id: LayerId,
    name: String,
    visible: bool,
}

pub(crate) fn show(ui: &mut egui::Ui, app: &mut LascauxApp) {
    // A widget wider than this column would grow the panel and shift the canvas.
    ui.set_max_width(ui.available_width());
    ui.heading("Layers");
    ui.horizontal_wrapped(|ui| {
        if ui.button("New layer").clicked() {
            app.add_layer();
        }
        if ui.button("Duplicate").clicked() {
            app.duplicate_layer();
        }
        if ui.button("Delete").clicked() {
            app.delete_layer();
        }
    });

    let current = app
        .session()
        .document()
        .opacity(app.active())
        .map(|opacity| opacity.value())
        .unwrap_or(1.0);
    let mut value = app.context().opacity_draft.unwrap_or(current);
    ui.label(format!("Opacity {value:.2}"));
    ui.spacing_mut().slider_width = 100.0;
    let response = ui.add(egui::Slider::new(&mut value, 0.0..=1.0).show_value(false));
    if response.drag_stopped() || response.lost_focus() {
        app.context_mut().opacity_draft = None;
        if value != current {
            app.set_layer_opacity(value);
        }
    } else if response.dragged() || response.changed() {
        app.context_mut().opacity_draft = Some(value);
    }

    let active = app.active();
    ui.horizontal(|ui| {
        if ui.button("Up").clicked() {
            app.move_layer(active, 1);
        }
        if ui.button("Down").clicked() {
            app.move_layer(active, -1);
        }
    });

    let mut name_draft = app.context().name_draft.clone();
    let rows = layer_rows(app);
    let mut commit_name = None;
    let mut pick = None;
    let mut visibility = None;

    egui::ScrollArea::vertical()
        .id_salt("layer-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_max_width(ui.available_width());
            for row in rows.iter().rev() {
                let selected = row.id == active;
                let mut frame = egui::Frame::NONE.inner_margin(egui::Margin::symmetric(2, 2));
                if selected {
                    frame = frame.fill(ui.visuals().selection.bg_fill);
                }
                frame.show(ui, |ui| {
                    ui.set_max_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let mut visible = row.visible;
                        if ui
                            .add(egui::Checkbox::without_text(&mut visible))
                            .on_hover_text("Visible")
                            .changed()
                        {
                            visibility = Some((row.id, visible));
                        }
                        let width = ui.available_width().clamp(48.0, 140.0);
                        if selected {
                            let mut text = name_draft.clone().unwrap_or_else(|| row.name.clone());
                            let response = ui.add(
                                egui::TextEdit::singleline(&mut text)
                                    .id(egui::Id::unique(("layer-name", row.id.raw())))
                                    .desired_width(width),
                            );
                            if response.changed() {
                                name_draft = Some(text.clone());
                            }
                            if response.lost_focus() {
                                commit_name = Some(text);
                                name_draft = None;
                            }
                        } else {
                            let response = ui.add_sized(
                                [width, ui.spacing().interact_size.y],
                                egui::Button::selectable(false, &row.name).truncate(),
                            );
                            if response.clicked() {
                                pick = Some(row.id);
                            }
                        }
                    });
                });
            }
        });

    app.context_mut().name_draft = name_draft;
    if let Some(name) = commit_name {
        app.rename_layer(active, name);
    }
    if let Some((id, visible)) = visibility {
        app.set_layer_visible(id, visible);
    }
    if let Some(id) = pick {
        app.select_layer(id);
    }
}

fn layer_rows(app: &LascauxApp) -> Vec<LayerRow> {
    let document = app.session().document();
    document
        .layer_ids()
        .map(|id| LayerRow {
            id,
            name: document.layer_name(id).unwrap_or("").to_string(),
            visible: document.is_visible(id).unwrap_or(false),
        })
        .collect()
}
