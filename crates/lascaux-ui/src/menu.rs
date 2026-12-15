use super::LascauxApp;
use super::shortcuts::{self, Action};

pub(crate) fn show(app: &mut LascauxApp, ui: &mut egui::Ui) {
    egui::MenuBar::new().ui(ui, |ui| {
        let enabled = app.file_menu_enabled();
        let has_document = app.document_id.is_some();
        let document_ready = enabled && has_document;
        ui.menu_button("File", |ui| {
            if item(ui, enabled, "New…", Action::NewDocument) {
                app.new_document();
            }
            if item(ui, enabled, "Open…", Action::Open) {
                app.open();
            }
            if plain(ui, has_document, "Close") {
                app.close_document();
            }
            if plain(ui, document_ready, "Import as Layer…") {
                app.import_layer();
            }
            if item(ui, document_ready, "Save", Action::Save) {
                app.save(false);
            }
            if item(ui, document_ready, "Save As…", Action::SaveAs) {
                app.save(true);
            }
            if plain(ui, document_ready, "Export PNG…") {
                app.export();
            }
            ui.separator();
            if plain(ui, enabled, "Backup Studio…") {
                app.backup_studio();
            }
            if plain(ui, enabled, "Restore Studio…") {
                app.restore_studio_file();
            }
        });
        ui.menu_button("Edit", |ui| {
            if item(ui, has_document, "Undo", Action::Undo) {
                app.undo();
            }
            if item(ui, has_document, "Redo", Action::Redo) {
                app.redo();
            }
        });
        ui.menu_button("Select", |ui| {
            if item(ui, has_document, "All", Action::SelectAll) {
                app.select_all();
            }
            if item(ui, has_document, "Deselect", Action::Deselect) {
                app.deselect();
            }
            if item(ui, has_document, "Inverse", Action::InvertSelection) {
                app.invert_selection();
            }
        });
        ui.menu_button("Image", |ui| {
            if plain(ui, has_document, "Resize…") {
                app.open_resize();
            }
            if plain(ui, has_document, "Rotate 90") {
                app.rotate();
            }
            if plain(ui, has_document, "Blur…") {
                app.open_blur();
            }
            if plain(ui, has_document, "Generate…") {
                app.open_generate();
            }
        });
        ui.menu_button("Object", |ui| {
            if plain(ui, enabled, "New Brush from Current") {
                app.capture_brush_from_current();
            }
            ui.separator();
            let ids: Vec<_> = app.objects.ids().collect();
            if ids.is_empty() {
                ui.label("No objects");
            }
            for id in ids {
                let Ok(name) = app.objects.name(id) else {
                    continue;
                };
                let kind = app
                    .objects
                    .kind(id)
                    .map(|kind| kind.label())
                    .unwrap_or("Object");
                if plain(ui, true, &format!("{kind}: {name}")) {
                    app.inspect_object(id, false);
                }
            }
        });
        ui.menu_button("View", |ui| {
            if item(ui, has_document, "Fit on Screen", Action::FitOnScreen) {
                app.view_mut().fit();
            }
            let mut button = egui::Button::new("Actual Size");
            if let Some(shortcut) = shortcuts::shortcut(Action::ActualSize) {
                button =
                    button.shortcut_text(format!("100%  {}", ui.ctx().format_shortcut(&shortcut)));
            }
            if clicked(ui, has_document, button) {
                app.show_actual_size();
            }
        });
        ui.menu_button("Window", |ui| {
            if plain(ui, true, "Reset Layout") {
                app.reset_layout();
            }
            if plain(ui, true, "Restore Tools") {
                app.restore_tools();
            }
            if plain(ui, has_document, "Focus Artwork") {
                app.focus_artwork();
            }
            if plain(ui, has_document, "Maximize Artwork") {
                app.maximize_artwork();
            }
            let open_view = app.world.focused_view();
            if plain(ui, open_view.is_some(), "Close View")
                && let Some(view) = open_view
            {
                app.close_view(view);
            }
            let closed = app.objects.closed_views();
            if !closed.is_empty() {
                ui.separator();
                ui.label("Closed views");
                for id in closed {
                    let label = app.objects.name(id).unwrap_or("Artwork").to_string();
                    if plain(ui, true, &label) {
                        app.show_object(id);
                    }
                }
            }
            ui.separator();
            let ids: Vec<_> = app.studio.documents().collect();
            for id in ids {
                let mark = if app.document_id == Some(id) {
                    "• "
                } else {
                    ""
                };
                let label = format!("{mark}{}", app.document_title(id));
                if plain(ui, true, &label) {
                    app.switch_to(id);
                }
            }
        });
    });
}

fn item(ui: &mut egui::Ui, enabled: bool, label: &str, action: Action) -> bool {
    let mut button = egui::Button::new(label);
    if let Some(shortcut) = shortcuts::shortcut(action) {
        button = button.shortcut_text(ui.ctx().format_shortcut(&shortcut));
    }
    clicked(ui, enabled, button)
}

fn plain(ui: &mut egui::Ui, enabled: bool, label: &str) -> bool {
    clicked(ui, enabled, egui::Button::new(label))
}

fn clicked(ui: &mut egui::Ui, enabled: bool, button: egui::Button<'_>) -> bool {
    let clicked = ui.add_enabled(enabled, button).clicked();
    if clicked {
        ui.close();
    }
    clicked
}
