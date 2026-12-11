use lascaux_engine::Document;

use super::LascauxApp;

pub(crate) enum Modal {
    None,
    NewDocument {
        width_text: String,
        height_text: String,
    },
    ConfirmDiscard(Discard),
}

/// What confirming the discard of unsaved edits does.
pub(crate) enum Discard {
    Replace {
        document: Document,
        file_name: String,
    },
    Close,
}

pub(crate) fn show(app: &mut LascauxApp, ctx: &egui::Context) {
    match &mut app.modal {
        Modal::None => {}
        Modal::NewDocument {
            width_text,
            height_text,
        } => {
            let status = &app.status;
            let response = egui::Modal::new(egui::Id::unique("new-document")).show(ctx, |ui| {
                ui.heading("New document");
                ui.label("Width");
                ui.text_edit_singleline(width_text);
                ui.label("Height");
                ui.text_edit_singleline(height_text);
                if !status.is_empty() {
                    let color = ui.visuals().error_fg_color;
                    ui.colored_label(color, status);
                }
                ui.horizontal(|ui| (ui.button("Create").clicked(), ui.button("Cancel").clicked()))
                    .inner
            });
            let (create, cancel) = response.inner;
            if create {
                app.create_document();
            } else if cancel || response.should_close() {
                app.close_modal();
            }
        }
        Modal::ConfirmDiscard(_) => {
            let file_name = &app.file_name;
            let response = egui::Modal::new(egui::Id::unique("confirm-discard")).show(ctx, |ui| {
                ui.label(format!("Discard unsaved changes to {file_name}?"));
                ui.horizontal(|ui| {
                    (
                        ui.button("Discard").clicked(),
                        ui.button("Cancel").clicked(),
                    )
                })
                .inner
            });
            let (discard, cancel) = response.inner;
            if discard {
                app.confirm_discard();
            } else if cancel || response.should_close() {
                app.close_modal();
            }
        }
    }
}
