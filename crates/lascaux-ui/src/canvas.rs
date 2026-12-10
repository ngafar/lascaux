use lascaux_engine::{Document, Revision};

/// The cached texture for the canvas area.
pub(crate) struct Canvas {
    texture: Option<DocumentTexture>,
}

/// The uploaded image of the document at `revision`.
struct DocumentTexture {
    revision: Revision,
    handle: egui::TextureHandle,
}

impl Canvas {
    pub fn new() -> Self {
        Self { texture: None }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, document: &Document, revision: Revision) {
        let (width, height) = (document.width(), document.height());
        let max_side = ui.ctx().input(|input| input.max_texture_side);
        if width as usize > max_side || height as usize > max_side {
            self.texture = None;
            ui.label("The document is too large to draw.");
            return;
        }

        let options = egui::TextureOptions::NEAREST;
        let texture = match &mut self.texture {
            Some(texture) if texture.revision == revision => texture,
            Some(texture) => {
                texture.handle.set(document_image(document), options);
                texture.revision = revision;
                texture
            }
            None => self.texture.insert(DocumentTexture {
                revision,
                handle: ui
                    .ctx()
                    .load_texture("document", document_image(document), options),
            }),
        };

        let scale = canvas_scale(width, height, ui.available_size());
        ui.add(egui::Image::from_texture(&texture.handle).fit_to_original_size(scale));
    }
}

fn document_image(document: &Document) -> egui::ColorImage {
    let size = [document.width() as usize, document.height() as usize];
    egui::ColorImage::from_rgba_unmultiplied(size, &document.composite_rgba8())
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
