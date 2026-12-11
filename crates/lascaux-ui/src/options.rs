use super::LascauxApp;
use super::canvas::Tool;

pub(crate) fn show(app: &mut LascauxApp, ui: &mut egui::Ui) {
    let tool = app.canvas.tool();
    let mut fit = false;
    let mut actual = false;
    ui.horizontal(|ui| {
        ui.set_min_height(ui.spacing().interact_size.y);
        ui.label(match tool {
            Tool::Hand => "Hand",
            Tool::Zoom => "Zoom",
        });
        if tool == Tool::Zoom {
            fit = ui.button("Fit on Screen").clicked();
            actual = ui.button("Actual Size").clicked();
        }
    });
    if fit {
        app.canvas.fit();
    }
    if actual {
        app.canvas.actual_size(app.session.document());
    }
}
