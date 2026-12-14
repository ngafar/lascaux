use lascaux_engine::SelectionMode;

use super::LascauxApp;
use super::canvas::Tool;

pub(crate) fn show(app: &mut LascauxApp, ui: &mut egui::Ui) {
    let tool = app.tool();
    let mut fit = false;
    let mut actual = false;
    ui.horizontal(|ui| {
        ui.set_min_height(ui.spacing().interact_size.y);
        ui.label(match tool {
            Tool::Hand => "Hand",
            Tool::Zoom => "Zoom",
            Tool::Brush => "Brush",
            Tool::Eraser => "Eraser",
            Tool::Marquee => "Rectangular Marquee",
            Tool::Lasso => "Freehand Lasso",
        });
        if tool == Tool::Zoom {
            fit = ui.button("Fit on Screen").clicked();
            actual = ui.button("Actual Size").clicked();
        }
        if matches!(tool, Tool::Brush | Tool::Eraser) {
            ui.spacing_mut().slider_width = 72.0;
            ui.add(egui::Slider::new(&mut app.brush.size, 1.0..=128.0).text("Size"));
            ui.add(
                egui::Slider::new(&mut app.brush.opacity, 0.0..=1.0)
                    .text("Opacity")
                    .max_decimals(2),
            );
            if tool == Tool::Brush {
                ui.color_edit_button_srgb(&mut app.brush.color);
            }
        }
        if matches!(tool, Tool::Marquee | Tool::Lasso) {
            ui.selectable_value(&mut app.selection_mode, SelectionMode::Replace, "Replace");
            ui.selectable_value(&mut app.selection_mode, SelectionMode::Add, "Add");
            ui.selectable_value(&mut app.selection_mode, SelectionMode::Subtract, "Subtract");
            ui.selectable_value(
                &mut app.selection_mode,
                SelectionMode::Intersect,
                "Intersect",
            );
        }
    });
    if fit && app.document_id.is_some() {
        app.view_mut().fit();
    }
    if actual {
        app.show_actual_size();
    }
}
