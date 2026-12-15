//! Object commands and the inspector.
//!
//! The catalog lives in `lascaux-studio`. This module applies a capability to
//! the open window: a new session, a view, or the shared brush.

use lascaux_studio::{
    ArtworkDuplicate, BrushSpec, Capability, ObjectError, ObjectIdentity, ObjectRole, ObjectType,
    PropertyId, PropertyValue, Removed,
};

use super::LascauxApp;
use super::canvas::Canvas;
use crate::Modal;
use crate::dialogs::Discard;

pub(crate) fn show_inspector(app: &mut LascauxApp, ui: &mut egui::Ui) {
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.set_max_width(ui.available_width());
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
            let selected = app.inspected == Some(id);
            let response = ui.selectable_label(selected, format!("{kind}  {name}"));
            if response.clicked() {
                app.inspect_object(id, false);
            }
            response.context_menu(|ui| capability_menu(app, ui, id));
        }
        ui.separator();
        let Some(id) = app.inspected else {
            ui.label("Select an object to inspect it.");
            return;
        };
        let inspection = match app.objects.inspect(id, &app.studio) {
            Ok(inspection) => inspection,
            Err(error) => {
                ui.label(error.to_string());
                return;
            }
        };
        ui.label(format!("Id {}", inspection.identity.raw()));
        ui.label(format!("Type {}", inspection.kind.label()));
        if inspection.kind == ObjectType::Artwork
            && let Ok(Some(document)) = app.objects.document(id)
            && let Some(context) = app.contexts.get(&document)
        {
            ui.label(format!("File {}", context.file_name));
        }
        let properties = inspection.properties.clone();
        let capabilities = inspection.capabilities.clone();
        for property in properties {
            match property.id {
                PropertyId::Name => show_name(app, ui, id, &property),
                PropertyId::Size | PropertyId::Opacity if property.editable => {
                    show_number(app, ui, id, &property);
                }
                PropertyId::Color if property.editable => show_color(app, ui, id, &property),
                _ => {
                    ui.label(format!(
                        "{}  {}",
                        property.label,
                        display_value(&property.value)
                    ));
                }
            }
        }
        ui.separator();
        for capability in capabilities {
            if matches!(capability, Capability::Inspect | Capability::Rename) {
                continue;
            }
            if ui.button(capability.label()).clicked() {
                app.run_capability(id, capability);
            }
        }
    });
}

pub(crate) fn capability_menu(app: &mut LascauxApp, ui: &mut egui::Ui, id: ObjectIdentity) {
    let Ok(capabilities) = app.objects.capabilities(id) else {
        return;
    };
    for capability in capabilities {
        if ui.button(capability.label()).clicked() {
            ui.close();
            app.run_capability(id, capability);
        }
    }
}

fn show_name(
    app: &mut LascauxApp,
    ui: &mut egui::Ui,
    id: ObjectIdentity,
    property: &lascaux_studio::Property,
) {
    let PropertyValue::Text(current) = &property.value else {
        return;
    };
    ui.horizontal(|ui| {
        ui.label(property.label);
        let mut draft = app.name_draft.clone().unwrap_or_else(|| current.clone());
        let edit = egui::TextEdit::singleline(&mut draft)
            .id(ui.scope_id().with(("object-name", id.raw())))
            .desired_width(140.0)
            .show(ui);
        if app.focus_name {
            edit.response.request_focus();
            app.focus_name = false;
        }
        if edit.response.changed() {
            app.name_draft = Some(draft.clone());
        }
        let commit =
            edit.response.lost_focus() || ui.input(|input| input.key_pressed(egui::Key::Enter));
        if commit
            && draft != *current
            && let Err(error) = app.rename_object(id, &draft)
        {
            app.set_focused_status(error.to_string());
        }
    });
}

fn show_number(
    app: &mut LascauxApp,
    ui: &mut egui::Ui,
    id: ObjectIdentity,
    property: &lascaux_studio::Property,
) {
    let PropertyValue::Number(current) = property.value else {
        return;
    };
    let range = match property.id {
        PropertyId::Opacity => 0.0..=1.0,
        _ => 1.0..=8192.0,
    };
    let mut value = current;
    let changed = ui
        .add(egui::Slider::new(&mut value, range).text(property.label))
        .changed();
    if changed && value != current {
        let update = PropertyValue::Number(value);
        if let Err(error) = app.set_object_property(id, property.id, update) {
            app.set_focused_status(error.to_string());
        }
    }
}

fn show_color(
    app: &mut LascauxApp,
    ui: &mut egui::Ui,
    id: ObjectIdentity,
    property: &lascaux_studio::Property,
) {
    let PropertyValue::Color(current) = property.value else {
        return;
    };
    let mut color = current;
    ui.horizontal(|ui| {
        ui.label(property.label);
        if ui.color_edit_button_srgb(&mut color).changed()
            && let Err(error) =
                app.set_object_property(id, property.id, PropertyValue::Color(color))
        {
            app.set_focused_status(error.to_string());
        }
    });
}

fn display_value(value: &PropertyValue) -> String {
    match value {
        PropertyValue::Text(text) => text.clone(),
        PropertyValue::Integer(value) => value.to_string(),
        PropertyValue::Number(value) => format!("{value:.2}"),
        PropertyValue::Color(color) => format!("{}, {}, {}", color[0], color[1], color[2]),
    }
}

impl LascauxApp {
    pub(crate) fn capture_brush_from_current(&mut self) {
        let name = self.fresh_brush_name();
        let spec = BrushSpec {
            size: self.brush.size,
            color: self.brush.color,
            opacity: self.brush.opacity,
        };
        match self.objects.capture_brush(name, spec) {
            Ok(id) => {
                self.inspect_object(id, false);
                self.mark_chrome();
            }
            Err(error) => self.set_focused_status(error.to_string()),
        }
    }

    pub(crate) fn inspect_object(&mut self, id: ObjectIdentity, rename: bool) {
        if self.objects.inspect(id, &self.studio).is_err() {
            return;
        }
        self.inspected = Some(id);
        self.name_draft = None;
        self.focus_name = rename;
        if let Some(window) = self.world.chrome(ObjectRole::Inspector) {
            let _ = self.world.set_visible(window, true);
            let _ = self.world.focus(window);
        }
    }

    pub(crate) fn run_capability(&mut self, id: ObjectIdentity, capability: Capability) {
        if self.workspace_locked() {
            return;
        }
        match capability {
            Capability::Inspect => self.inspect_object(id, false),
            Capability::Rename => self.inspect_object(id, true),
            Capability::Duplicate => self.duplicate_object(id),
            Capability::Delete => self.request_delete(id),
            Capability::Show => self.show_object(id),
            Capability::CloseView => {
                if let Ok(Some(view)) = self.objects.view(id) {
                    self.close_view(view);
                }
            }
            Capability::Activate => self.activate_object(id),
        }
    }

    pub(crate) fn show_object(&mut self, id: ObjectIdentity) {
        if self.workspace_locked() {
            return;
        }
        match self.objects.show(id, &mut self.world) {
            Ok(opened) => {
                self.views.entry(opened.view).or_insert_with(|| {
                    let mut canvas = Canvas::new();
                    canvas.fit();
                    canvas
                });
                self.sync_focus();
                self.mark_chrome();
            }
            Err(error) => self.set_focused_status(error.to_string()),
        }
    }

    pub(crate) fn activate_object(&mut self, id: ObjectIdentity) {
        match self.objects.activate(id) {
            Ok(spec) => {
                self.brush.size = spec.size;
                self.brush.color = spec.color;
                self.brush.opacity = spec.opacity;
            }
            Err(error) => self.set_focused_status(error.to_string()),
        }
    }

    pub(crate) fn rename_object(
        &mut self,
        id: ObjectIdentity,
        name: &str,
    ) -> Result<(), ObjectError> {
        self.objects.rename(id, name)?;
        if let Ok(Some(document)) = self.objects.document(id)
            && let Some(context) = self.contexts.get_mut(&document)
        {
            context.file_name = name.to_string();
        }
        self.name_draft = None;
        self.mark_chrome();
        Ok(())
    }

    pub(crate) fn set_object_property(
        &mut self,
        id: ObjectIdentity,
        property: PropertyId,
        value: PropertyValue,
    ) -> Result<(), ObjectError> {
        self.objects.set_property(id, property, value)?;
        self.mark_chrome();
        Ok(())
    }

    pub(crate) fn duplicate_object(&mut self, id: ObjectIdentity) {
        if self.workspace_locked() {
            return;
        }
        let kind = match self.objects.kind(id) {
            Ok(kind) => kind,
            Err(error) => {
                self.set_focused_status(error.to_string());
                return;
            }
        };
        match kind {
            ObjectType::Brush => match self.objects.duplicate_brush(id) {
                Ok(copy) => {
                    self.inspect_object(copy, false);
                    self.mark_chrome();
                }
                Err(error) => self.set_focused_status(error.to_string()),
            },
            ObjectType::Artwork => match self.objects.duplicate_artwork(id, &mut self.studio) {
                Ok(copy) => self.install_duplicate(copy),
                Err(error) => self.set_focused_status(error.to_string()),
            },
        }
    }

    pub(crate) fn request_delete(&mut self, id: ObjectIdentity) {
        if self.workspace_locked() {
            return;
        }
        if let Ok(Some(document)) = self.objects.document(id)
            && self.document_is_unsaved(document)
        {
            self.modal = Modal::ConfirmDiscard(Discard::CloseDocument(document));
            return;
        }
        self.finish_delete(id);
    }

    pub(crate) fn finish_delete(&mut self, id: ObjectIdentity) {
        self.cancel_gestures();
        self.world.end_gesture();
        match self.objects.delete(id, &mut self.studio, &mut self.world) {
            Ok(Removed::Artwork { document, views }) => {
                for view in views {
                    self.views.remove(&view);
                }
                self.contexts.remove(&document);
                self.platform.release_document(document);
                if self.inspected == Some(id) {
                    self.inspected = None;
                    self.name_draft = None;
                }
                self.sync_focus();
                self.window_status.clear();
                self.mark_art();
            }
            Ok(Removed::Brush) => {
                if self.inspected == Some(id) {
                    self.inspected = None;
                    self.name_draft = None;
                }
                self.mark_chrome();
            }
            Err(error) => self.set_focused_status(error.to_string()),
        }
    }

    fn fresh_brush_name(&self) -> String {
        let mut name = "Brush".to_string();
        let mut index = 2u32;
        while self
            .objects
            .names()
            .iter()
            .any(|existing| *existing == name)
        {
            name = format!("Brush {index}");
            index += 1;
            if index > 10_000 {
                break;
            }
        }
        name
    }

    fn install_duplicate(&mut self, copy: ArtworkDuplicate) {
        let session = self
            .studio
            .session(copy.document)
            .expect("the copied document is open");
        let saved = session.revision();
        let active = super::top_layer(session.document());
        let name = self.objects.name(copy.object).unwrap_or("copy").to_string();
        self.contexts.insert(
            copy.document,
            super::DocumentContext {
                file_name: name.clone(),
                export_name: super::png_name_for(&name),
                project_name: None,
                saved,
                status: String::new(),
                active,
                name_draft: None,
                opacity_draft: None,
            },
        );
        if let Ok(opened) = self.objects.show(copy.object, &mut self.world) {
            let mut canvas = Canvas::new();
            canvas.fit();
            self.views.insert(opened.view, canvas);
        }
        self.platform.bind_opened_project(copy.document, false);
        self.sync_focus();
        self.modal = Modal::None;
        self.mark_art();
        self.inspect_object(copy.object, false);
    }
}
