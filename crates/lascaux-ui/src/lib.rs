//! Editor window for Lascaux.
//!
//! The window shows the current document. Resize, rotate, blur, undo, and redo
//! call [`Session::execute`].

use lascaux_engine::{Command, Document, Revision, Rgba, Session};

struct LascauxApp {
    session: Session,
    width_text: String,
    height_text: String,
    radius_text: String,
    status: String,
    texture: Option<CanvasTexture>,
}

/// The uploaded image of the document at `revision`.
struct CanvasTexture {
    revision: Revision,
    handle: egui::TextureHandle,
}

impl LascauxApp {
    fn new() -> Self {
        let session = Session::new(startup_document());
        let width_text = session.document().width().to_string();
        let height_text = session.document().height().to_string();
        Self {
            session,
            width_text,
            height_text,
            radius_text: "1".to_string(),
            status: String::new(),
            texture: None,
        }
    }

    fn resize(&mut self) {
        let width = self.width_text.trim().parse::<u32>();
        let height = self.height_text.trim().parse::<u32>();
        let (Ok(width), Ok(height)) = (width, height) else {
            self.status = "width and height must be whole numbers".to_string();
            return;
        };
        self.execute(Command::Resize { width, height });
    }

    fn rotate(&mut self) {
        self.execute(Command::Rotate { degrees: 90.0 });
    }

    fn blur(&mut self) {
        let Ok(radius) = self.radius_text.trim().parse::<f32>() else {
            self.status = "blur radius must be a number".to_string();
            return;
        };
        self.execute(Command::GaussianBlur { radius });
    }

    fn undo(&mut self) {
        self.execute(Command::Undo);
    }

    fn redo(&mut self) {
        self.execute(Command::Redo);
    }

    fn execute(&mut self, command: Command) {
        let width = self.session.document().width();
        let height = self.session.document().height();
        match self.session.execute(command) {
            Ok(()) => {
                let document = self.session.document();
                if document.width() != width || document.height() != height {
                    self.width_text = document.width().to_string();
                    self.height_text = document.height().to_string();
                }
                self.status.clear();
            }
            Err(error) => self.status = error.to_string(),
        }
    }

    fn menu(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("Image", |ui| {
                if ui.button("Resize").clicked() {
                    self.resize();
                    ui.close();
                }
                if ui.button("Rotate 90").clicked() {
                    self.rotate();
                    ui.close();
                }
                if ui.button("Blur").clicked() {
                    self.blur();
                    ui.close();
                }
                if ui.button("Undo").clicked() {
                    self.undo();
                    ui.close();
                }
                if ui.button("Redo").clicked() {
                    self.redo();
                    ui.close();
                }
            });
        });
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            let (width, height) = {
                let document = self.session.document();
                (document.width(), document.height())
            };
            ui.label(format!("{width} x {height}"));
            ui.separator();
            ui.label("Width");
            ui.text_edit_singleline(&mut self.width_text);
            ui.label("Height");
            ui.text_edit_singleline(&mut self.height_text);
            if ui.button("Resize").clicked() {
                self.resize();
            }
            if ui.button("Rotate 90").clicked() {
                self.rotate();
            }
            ui.label("Blur radius");
            ui.text_edit_singleline(&mut self.radius_text);
            if ui.button("Blur").clicked() {
                self.blur();
            }
            ui.separator();
            if ui.button("Undo").clicked() {
                self.undo();
            }
            if ui.button("Redo").clicked() {
                self.redo();
            }
            if !self.status.is_empty() {
                ui.separator();
                let color = ui.visuals().error_fg_color;
                ui.colored_label(color, &self.status);
            }
        });
    }

    fn paint_document(&mut self, ui: &mut egui::Ui) {
        let document = self.session.document();
        let (width, height) = (document.width(), document.height());
        let max_side = ui.ctx().input(|input| input.max_texture_side);
        if width as usize > max_side || height as usize > max_side {
            self.texture = None;
            ui.label("The document is too large to draw.");
            return;
        }

        let revision = self.session.revision();
        let options = egui::TextureOptions::NEAREST;
        let texture = match &mut self.texture {
            Some(texture) if texture.revision == revision => texture,
            Some(texture) => {
                texture.handle.set(document_image(document), options);
                texture.revision = revision;
                texture
            }
            None => self.texture.insert(CanvasTexture {
                revision,
                handle: ui
                    .ctx()
                    .load_texture("document", document_image(document), options),
            }),
        };

        let scale = canvas_scale(width, height, ui.available_size());
        ui.add(egui::Image::from_texture(&texture.handle).fit_to_original_size(scale));
    }

    fn show(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("menu").show(ui, |ui| self.menu(ui));
        egui::Panel::left("controls")
            .resizable(true)
            .default_size(220.0)
            .show(ui, |ui| self.controls(ui));
        egui::CentralPanel::default().show(ui, |ui| self.paint_document(ui));
    }
}

impl eframe::App for LascauxApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

fn document_image(document: &Document) -> egui::ColorImage {
    let size = [document.width() as usize, document.height() as usize];
    egui::ColorImage::from_rgba_unmultiplied(size, &document.composite_rgba8())
}

/// Opens the desktop window and runs until it closes.
#[cfg(not(target_arch = "wasm32"))]
pub fn run() -> eframe::Result {
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Lascaux")
            .with_inner_size(egui::vec2(960.0, 640.0)),
        centered: true,
        ..Default::default()
    };
    eframe::run_native("lascaux", native_options, app_creator())
}

#[cfg(target_arch = "wasm32")]
pub use eframe::WebRunner;

/// Runs the editor on a browser canvas.
///
/// The caller keeps `runner` alive while the editor runs.
#[cfg(target_arch = "wasm32")]
pub async fn run_web(
    runner: &WebRunner,
    canvas: eframe::web_sys::HtmlCanvasElement,
) -> Result<(), eframe::wasm_bindgen::JsValue> {
    runner
        .start(canvas, eframe::WebOptions::default(), app_creator())
        .await
}

fn app_creator() -> eframe::AppCreator<'static> {
    Box::new(|_creation| Ok(Box::new(LascauxApp::new())))
}

fn startup_document() -> Document {
    let mut document = Document::new(4, 4).expect("4 by 4 canvas");
    let id = document.layer_ids().next().expect("one layer");
    for (x, y, pixel) in [
        (
            0,
            0,
            Rgba {
                r: 220,
                g: 48,
                b: 32,
                a: 255,
            },
        ),
        (
            1,
            0,
            Rgba {
                r: 240,
                g: 180,
                b: 32,
                a: 255,
            },
        ),
        (
            0,
            1,
            Rgba {
                r: 32,
                g: 96,
                b: 210,
                a: 255,
            },
        ),
    ] {
        document
            .set_pixel(id, x, y, pixel)
            .expect("pixel inside canvas");
    }
    document
}

fn canvas_scale(width: u32, height: u32, available: egui::Vec2) -> f32 {
    if !available.x.is_finite()
        || !available.y.is_finite()
        || available.x < 1.0
        || available.y < 1.0
    {
        return 32.0;
    }
    let fit = (available.x / width as f32).min(available.y / height as f32);
    if fit >= 1.0 { fit.floor() } else { fit }
}

#[cfg(test)]
mod tests {
    use super::LascauxApp;

    fn canvas_size(app: &LascauxApp) -> (u32, u32) {
        let document = app.session.document();
        (document.width(), document.height())
    }

    /// Runs one frame and returns the images uploaded for textures other than the font atlas.
    fn frame_uploads(ctx: &egui::Context, app: &mut LascauxApp) -> Vec<egui::ColorImage> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(960.0, 640.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| app.show(ui));
        let uploads = output
            .textures_delta
            .set
            .drain()
            .filter(|(id, _)| *id != egui::TextureId::default())
            .flat_map(|(_, deltas)| deltas)
            .map(|delta| {
                let egui::ImageData::Color(image) = delta.image;
                (*image).clone()
            })
            .collect();
        output.drop_without_applying_deltas();
        uploads
    }

    fn document_pixels(app: &LascauxApp) -> egui::ColorImage {
        let document = app.session.document();
        let size = [document.width() as usize, document.height() as usize];
        egui::ColorImage::from_rgba_unmultiplied(size, &document.composite_rgba8())
    }

    #[test]
    fn canvas_texture_uploads_only_when_the_document_changes() {
        let ctx = egui::Context::default();
        let mut app = LascauxApp::new();

        assert_eq!(frame_uploads(&ctx, &mut app), [document_pixels(&app)]);
        assert_eq!(frame_uploads(&ctx, &mut app), []);

        app.rotate();
        assert_eq!(frame_uploads(&ctx, &mut app), [document_pixels(&app)]);
        assert_eq!(frame_uploads(&ctx, &mut app), []);

        app.undo();
        assert_eq!(frame_uploads(&ctx, &mut app), [document_pixels(&app)]);
        assert_eq!(frame_uploads(&ctx, &mut app), []);

        app.undo();
        assert!(!app.status.is_empty());
        assert_eq!(frame_uploads(&ctx, &mut app), []);
    }

    #[test]
    fn resize_undo_restores_canvas_size() {
        let mut app = LascauxApp::new();
        assert_eq!(canvas_size(&app), (4, 4));
        let bytes = app.session.document().composite_rgba8();
        let opaque = bytes.chunks(4).filter(|pixel| pixel[3] != 0).count();
        assert!(opaque >= 2, "startup canvas needs opaque pixels");

        app.width_text = "6".to_string();
        app.height_text = "3".to_string();
        app.resize();
        assert_eq!(canvas_size(&app), (6, 3));

        app.undo();
        assert_eq!(canvas_size(&app), (4, 4));
    }

    #[test]
    fn failed_commands_leave_canvas_size() {
        let mut app = LascauxApp::new();
        app.undo();
        assert_eq!(canvas_size(&app), (4, 4));

        app.width_text = "8".to_string();
        app.height_text = "2".to_string();
        app.resize();
        assert_eq!(canvas_size(&app), (8, 2));

        app.width_text = "0".to_string();
        app.resize();
        assert_eq!(canvas_size(&app), (8, 2));

        app.width_text = "many".to_string();
        app.resize();
        assert_eq!(canvas_size(&app), (8, 2));
    }
}
