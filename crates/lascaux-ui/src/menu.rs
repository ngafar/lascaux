use super::LascauxApp;

pub(crate) fn show(app: &mut LascauxApp, ui: &mut egui::Ui) {
    egui::MenuBar::new().ui(ui, |ui| {
        ui.menu_button("File", |ui| {
            let enabled = app.file_menu_enabled();
            if ui.add_enabled(enabled, egui::Button::new("New…")).clicked() {
                app.new_document();
                ui.close();
            }
            if ui
                .add_enabled(enabled, egui::Button::new("Open…"))
                .clicked()
            {
                app.open();
                ui.close();
            }
            if ui
                .add_enabled(enabled, egui::Button::new("Export…"))
                .clicked()
            {
                app.export();
                ui.close();
            }
        });
        ui.menu_button("Image", |ui| {
            if ui.button("Resize").clicked() {
                app.resize();
                ui.close();
            }
            if ui.button("Rotate 90").clicked() {
                app.rotate();
                ui.close();
            }
            if ui.button("Blur").clicked() {
                app.blur();
                ui.close();
            }
            if ui.button("Undo").clicked() {
                app.undo();
                ui.close();
            }
            if ui.button("Redo").clicked() {
                app.redo();
                ui.close();
            }
        });
        ui.menu_button("View", |ui| {
            if ui.button("Fit on Screen").clicked() {
                app.canvas.fit();
                ui.close();
            }
            if ui
                .add(egui::Button::new("Actual Size").shortcut_text("100%"))
                .clicked()
            {
                app.canvas.actual_size(app.session.document());
                ui.close();
            }
        });
    });
}
