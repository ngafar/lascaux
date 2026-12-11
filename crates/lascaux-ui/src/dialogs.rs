use lascaux_engine::Document;

use super::LascauxApp;

pub(crate) enum Modal {
    None,
    NewDocument {
        width_text: String,
        height_text: String,
    },
    Resize {
        width_text: String,
        height_text: String,
    },
    Blur {
        radius_text: String,
    },
    ConfirmDiscard(Discard),
}

/// What confirming the discard of unsaved edits does.
pub(crate) enum Discard {
    Replace {
        document: Document,
        file_name: String,
        project: bool,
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
                text_field(ui, width_text, "new-width");
                ui.label("Height");
                text_field(ui, height_text, "new-height");
                error(ui, status);
                choice(ui, "Create")
            });
            let (create, cancel) = response.inner;
            if create {
                app.create_document();
            } else if cancel || response.should_close() {
                app.close_modal();
            }
        }
        Modal::Resize {
            width_text,
            height_text,
        } => {
            let status = &app.status;
            let response = egui::Modal::new(egui::Id::unique("resize")).show(ctx, |ui| {
                ui.heading("Resize");
                ui.label("Width");
                text_field(ui, width_text, "resize-width");
                ui.label("Height");
                text_field(ui, height_text, "resize-height");
                error(ui, status);
                choice(ui, "Resize")
            });
            let (confirm, cancel) = response.inner;
            if confirm {
                app.confirm_resize();
            } else if cancel || response.should_close() {
                app.cancel_resize_or_blur();
            }
        }
        Modal::Blur { radius_text } => {
            let status = &app.status;
            let response = egui::Modal::new(egui::Id::unique("blur")).show(ctx, |ui| {
                ui.heading("Blur");
                ui.label("Radius");
                text_field(ui, radius_text, "blur-radius");
                error(ui, status);
                choice(ui, "Blur")
            });
            let (confirm, cancel) = response.inner;
            if confirm {
                app.confirm_blur();
            } else if cancel || response.should_close() {
                app.cancel_resize_or_blur();
            }
        }
        Modal::ConfirmDiscard(_) => {
            let file_name = &app.file_name;
            let response = egui::Modal::new(egui::Id::unique("confirm-discard")).show(ctx, |ui| {
                ui.label(format!("Discard unsaved changes to {file_name}?"));
                choice(ui, "Discard")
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

fn text_field(ui: &mut egui::Ui, text: &mut String, id: &str) {
    ui.add(egui::TextEdit::singleline(text).id(egui::Id::unique(id)));
}

fn error(ui: &mut egui::Ui, status: &str) {
    if !status.is_empty() {
        ui.colored_label(ui.visuals().error_fg_color, status);
    }
}

fn choice(ui: &mut egui::Ui, confirm: &str) -> (bool, bool) {
    ui.horizontal(|ui| (ui.button(confirm).clicked(), ui.button("Cancel").clicked()))
        .inner
}
