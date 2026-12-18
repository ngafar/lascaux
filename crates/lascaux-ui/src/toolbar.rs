use super::LascauxApp;
use super::canvas::Tool;

pub(crate) const BUTTON: f32 = 28.0;

pub(crate) fn show(app: &mut LascauxApp, ui: &mut egui::Ui) {
    let tool = app.tool();
    let mut picked = None;
    egui::ScrollArea::vertical()
        .id_salt("tools")
        .show(ui, |ui| {
            show_buttons(ui, tool, &mut picked);
        });
    if let Some(tool) = picked {
        app.select_tool(tool);
    }
}

fn show_buttons(ui: &mut egui::Ui, tool: Tool, picked: &mut Option<Tool>) {
    ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
        if button(ui, tool == Tool::Brush, "Brush (B)", Tool::Brush) {
            *picked = Some(Tool::Brush);
        }
        if button(ui, tool == Tool::Eraser, "Eraser (E)", Tool::Eraser) {
            *picked = Some(Tool::Eraser);
        }
        if button(
            ui,
            tool == Tool::Marquee,
            "Rectangular Marquee (M)",
            Tool::Marquee,
        ) {
            *picked = Some(Tool::Marquee);
        }
        if button(ui, tool == Tool::Lasso, "Freehand Lasso (L)", Tool::Lasso) {
            *picked = Some(Tool::Lasso);
        }
        if button(ui, tool == Tool::Hand, "Hand (H)", Tool::Hand) {
            *picked = Some(Tool::Hand);
        }
        if button(ui, tool == Tool::Zoom, "Zoom (Z)", Tool::Zoom) {
            *picked = Some(Tool::Zoom);
        }
    });
}

fn button(ui: &mut egui::Ui, selected: bool, tip: &str, tool: Tool) -> bool {
    let response = ui
        .add(
            egui::Button::new("")
                .min_size(egui::vec2(BUTTON, BUTTON))
                .selected(selected),
        )
        .on_hover_text(tip);
    stroke_icon(ui, response.rect, tool);
    response.clicked()
}

fn stroke_icon(ui: &egui::Ui, rect: egui::Rect, tool: Tool) {
    let origin = rect.center() - egui::vec2(8.0, 8.0);
    let p = |x: f32, y: f32| origin + egui::vec2(x, y);
    let stroke = egui::Stroke::new(1.0, ui.visuals().text_color());
    let painter = ui.painter();
    match tool {
        Tool::Brush => {
            painter.circle_filled(p(8.0, 8.0), 4.5, ui.visuals().text_color());
        }
        Tool::Eraser => {
            painter.line_segment([p(3.0, 11.0), p(13.0, 5.0)], stroke);
            painter.line_segment([p(3.0, 5.0), p(13.0, 11.0)], stroke);
        }
        Tool::Marquee => {
            let corners = [p(3.0, 3.0), p(13.0, 3.0), p(13.0, 13.0), p(3.0, 13.0)];
            for index in 0..4 {
                painter.line_segment([corners[index], corners[(index + 1) % 4]], stroke);
            }
        }
        Tool::Lasso => {
            let points = [
                p(4.0, 11.0),
                p(3.0, 6.0),
                p(7.0, 3.0),
                p(12.0, 5.0),
                p(11.0, 10.0),
                p(7.0, 13.0),
            ];
            for pair in points.windows(2) {
                painter.line_segment([pair[0], pair[1]], stroke);
            }
            painter.line_segment([points[5], points[0]], stroke);
        }
        Tool::Zoom => {
            painter.circle_stroke(p(6.0, 6.0), 4.0, stroke);
            painter.line_segment([p(9.0, 9.0), p(14.0, 14.0)], stroke);
        }
        Tool::Hand => {
            for points in [
                [p(4.5, 7.0), p(4.5, 14.0), p(12.0, 14.0), p(12.0, 8.0)],
                [p(4.5, 7.0), p(4.5, 3.0), p(7.0, 3.0), p(7.0, 7.0)],
                [p(7.0, 7.0), p(7.0, 1.5), p(9.5, 1.5), p(9.5, 7.0)],
                [p(9.5, 8.0), p(9.5, 3.0), p(12.0, 3.0), p(12.0, 8.0)],
                [p(4.5, 10.0), p(1.5, 8.0), p(1.5, 5.5), p(4.5, 7.0)],
            ] {
                painter.add(egui::Shape::line(points.to_vec(), stroke));
            }
        }
    }
}
