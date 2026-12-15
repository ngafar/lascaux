//! Studio objects.
//!
//! An object has an identity, a type, a name, properties, and capabilities.
//! Artwork names an open document. The session keeps the pixels, the size, and
//! the layers. A brush stores its own settings. Activating a brush copies those
//! settings out and leaves the stored brush as it was. A window frame lives on
//! the world, so moving or resizing a frame does not change an object.
//!
//! This module does not draw and does not depend on egui.

use lascaux_engine::Document;

use crate::world::{OpenedView, ViewId, World, WorldError};
use crate::{DocumentId, Studio, StudioError};

const MAX_NAME: usize = 4096;

/// Identity of one studio object.
///
/// A catalog mints these starting at 1 and does not reuse one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectIdentity(u64);

impl ObjectIdentity {
    pub fn raw(self) -> u64 {
        self.0
    }

    pub(crate) fn from_raw(raw: u64) -> Self {
        Self(raw)
    }
}

/// The two kinds of object this step stores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectType {
    Artwork,
    Brush,
}

impl ObjectType {
    pub fn label(self) -> &'static str {
        match self {
            Self::Artwork => "Artwork",
            Self::Brush => "Brush",
        }
    }
}

/// An operation a context menu may offer.
///
/// [`Catalog::capabilities`] is the list for one object. An operation the
/// object does not list is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    Inspect,
    Rename,
    Duplicate,
    Delete,
    Show,
    CloseView,
    Activate,
}

impl Capability {
    pub fn label(self) -> &'static str {
        match self {
            Self::Inspect => "Inspect",
            Self::Rename => "Rename",
            Self::Duplicate => "Duplicate",
            Self::Delete => "Delete",
            Self::Show => "Show",
            Self::CloseView => "Close View",
            Self::Activate => "Activate",
        }
    }
}

/// Which property an edit addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyId {
    Name,
    Width,
    Height,
    Layers,
    Size,
    Opacity,
    Color,
}

/// A value shown in the inspector.
#[derive(Clone, Debug, PartialEq)]
pub enum PropertyValue {
    Text(String),
    Integer(u32),
    Number(f32),
    Color([u8; 3]),
}

/// One row of an inspection.
#[derive(Clone, Debug, PartialEq)]
pub struct Property {
    pub id: PropertyId,
    pub label: &'static str,
    pub value: PropertyValue,
    pub editable: bool,
}

/// What [`Catalog::inspect`] returns. It borrows nothing from the session.
#[derive(Clone, Debug, PartialEq)]
pub struct Inspection {
    pub identity: ObjectIdentity,
    pub kind: ObjectType,
    pub name: String,
    pub capabilities: Vec<Capability>,
    pub properties: Vec<Property>,
}

/// Settings stored on a brush, and the copy [`Catalog::activate`] returns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrushSpec {
    pub size: f32,
    pub color: [u8; 3],
    pub opacity: f32,
}

impl BrushSpec {
    pub fn validate(self) -> Result<(), ObjectError> {
        if !self.size.is_finite() || !(1.0..=8192.0).contains(&self.size) {
            return Err(ObjectError::InvalidValue);
        }
        if !self.opacity.is_finite() || !(0.0..=1.0).contains(&self.opacity) {
            return Err(ObjectError::InvalidValue);
        }
        Ok(())
    }
}

/// A new artwork session. The copy has no view yet and no file destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtworkDuplicate {
    pub object: ObjectIdentity,
    pub document: DocumentId,
    pub source: DocumentId,
}

/// What [`Catalog::delete`] removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removed {
    Brush,
    Artwork {
        document: DocumentId,
        views: Vec<ViewId>,
    },
}

/// Failure from an object operation. The catalog stays as it was.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ObjectError {
    #[error("no such object")]
    Unknown,
    #[error("the object does not support that")]
    Unsupported,
    #[error("the name is empty")]
    EmptyName,
    #[error("the name is too long")]
    NameTooLong,
    #[error("the value is not valid")]
    InvalidValue,
    #[error("the document is not open")]
    MissingDocument,
    #[error("the view could not be changed")]
    View(#[from] WorldError),
}

#[derive(Clone, Debug)]
struct Record {
    kind: ObjectType,
    name: String,
    document: Option<DocumentId>,
    view: Option<ViewId>,
    brush: Option<BrushSpec>,
}

/// The objects of one studio.
///
/// Artwork is registered when a document opens and removed when that document
/// closes. Brushes stay until they are deleted. View association is which view
/// currently shows an artwork, if the view is open.
#[derive(Clone, Debug)]
pub struct Catalog {
    next_id: u64,
    order: Vec<ObjectIdentity>,
    records: Vec<RecordSlot>,
}

#[derive(Clone, Debug)]
struct RecordSlot {
    id: ObjectIdentity,
    record: Record,
}

impl Default for Catalog {
    fn default() -> Self {
        Self::new()
    }
}

impl Catalog {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            order: Vec::new(),
            records: Vec::new(),
        }
    }

    pub fn ids(&self) -> impl Iterator<Item = ObjectIdentity> + '_ {
        self.order.iter().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub fn kind(&self, id: ObjectIdentity) -> Result<ObjectType, ObjectError> {
        Ok(self.record(id)?.kind)
    }

    pub fn name(&self, id: ObjectIdentity) -> Result<&str, ObjectError> {
        Ok(self.record(id)?.name.as_str())
    }

    pub fn names(&self) -> Vec<&str> {
        let mut names = Vec::with_capacity(self.order.len());
        for id in &self.order {
            if let Some(slot) = self.records.iter().find(|slot| slot.id == *id) {
                names.push(slot.record.name.as_str());
            }
        }
        names
    }

    /// The artwork registered for `document`, if it is still in the catalog.
    pub fn artwork_for(&self, document: DocumentId) -> Option<ObjectIdentity> {
        self.records.iter().find_map(|slot| {
            (slot.record.kind == ObjectType::Artwork && slot.record.document == Some(document))
                .then_some(slot.id)
        })
    }

    pub fn document(&self, id: ObjectIdentity) -> Result<Option<DocumentId>, ObjectError> {
        Ok(self.record(id)?.document)
    }

    pub fn view(&self, id: ObjectIdentity) -> Result<Option<ViewId>, ObjectError> {
        Ok(self.record(id)?.view)
    }

    pub fn object_for_view(&self, view: ViewId) -> Option<ObjectIdentity> {
        self.records
            .iter()
            .find_map(|slot| (slot.record.view == Some(view)).then_some(slot.id))
    }

    /// Artwork whose view is closed. The document is still open.
    pub fn closed_views(&self) -> Vec<ObjectIdentity> {
        self.order
            .iter()
            .copied()
            .filter(|id| {
                self.records.iter().any(|slot| {
                    slot.id == *id
                        && slot.record.kind == ObjectType::Artwork
                        && slot.record.view.is_none()
                })
            })
            .collect()
    }

    pub fn capabilities(&self, id: ObjectIdentity) -> Result<Vec<Capability>, ObjectError> {
        let record = self.record(id)?;
        let mut capabilities = vec![
            Capability::Inspect,
            Capability::Rename,
            Capability::Duplicate,
        ];
        match record.kind {
            ObjectType::Brush => capabilities.push(Capability::Activate),
            ObjectType::Artwork => capabilities.push(if record.view.is_some() {
                Capability::CloseView
            } else {
                Capability::Show
            }),
        }
        capabilities.push(Capability::Delete);
        Ok(capabilities)
    }

    /// Reads identity, type, name, and properties. Artwork size and layers come
    /// from the open session.
    pub fn inspect(&self, id: ObjectIdentity, studio: &Studio) -> Result<Inspection, ObjectError> {
        let record = self.record(id)?;
        let properties = self.properties(record, studio)?;
        Ok(Inspection {
            identity: id,
            kind: record.kind,
            name: record.name.clone(),
            capabilities: self.capabilities(id)?,
            properties,
        })
    }

    /// Registers the open document. The name is the object's name, not a file path.
    pub fn insert_artwork(
        &mut self,
        document: DocumentId,
        name: impl Into<String>,
    ) -> Result<ObjectIdentity, ObjectError> {
        let name = checked_name(name.into())?;
        if self.artwork_for(document).is_some() {
            return Err(ObjectError::Unsupported);
        }
        Ok(self.push(Record {
            kind: ObjectType::Artwork,
            name,
            document: Some(document),
            view: None,
            brush: None,
        }))
    }

    /// Stores a brush. The live tool is not read or changed.
    pub fn capture_brush(
        &mut self,
        name: impl Into<String>,
        spec: BrushSpec,
    ) -> Result<ObjectIdentity, ObjectError> {
        let name = checked_name(name.into())?;
        spec.validate()?;
        Ok(self.push(Record {
            kind: ObjectType::Brush,
            name,
            document: None,
            view: None,
            brush: Some(spec),
        }))
    }

    pub fn rename(&mut self, id: ObjectIdentity, name: &str) -> Result<(), ObjectError> {
        self.require(id, Capability::Rename)?;
        let name = checked_name(name.to_string())?;
        self.record_mut(id)?.name = name;
        Ok(())
    }

    /// Writes one editable property. Read-only properties are refused.
    pub fn set_property(
        &mut self,
        id: ObjectIdentity,
        property: PropertyId,
        value: PropertyValue,
    ) -> Result<(), ObjectError> {
        match property {
            PropertyId::Name => {
                let PropertyValue::Text(name) = value else {
                    return Err(ObjectError::InvalidValue);
                };
                self.rename(id, &name)
            }
            PropertyId::Size | PropertyId::Opacity | PropertyId::Color => {
                self.require(id, Capability::Inspect)?;
                let record = self.record(id)?;
                if record.kind != ObjectType::Brush {
                    return Err(ObjectError::Unsupported);
                }
                let mut spec = record.brush.ok_or(ObjectError::InvalidValue)?;
                match (property, value) {
                    (PropertyId::Size, PropertyValue::Number(size)) => spec.size = size,
                    (PropertyId::Opacity, PropertyValue::Number(opacity)) => spec.opacity = opacity,
                    (PropertyId::Color, PropertyValue::Color(color)) => spec.color = color,
                    _ => return Err(ObjectError::InvalidValue),
                }
                spec.validate()?;
                self.record_mut(id)?.brush = Some(spec);
                Ok(())
            }
            PropertyId::Width | PropertyId::Height | PropertyId::Layers => {
                Err(ObjectError::Unsupported)
            }
        }
    }

    /// Copies the stored brush. The catalog is not modified.
    pub fn activate(&self, id: ObjectIdentity) -> Result<BrushSpec, ObjectError> {
        self.require(id, Capability::Activate)?;
        self.record(id)?.brush.ok_or(ObjectError::InvalidValue)
    }

    pub fn duplicate_brush(&mut self, id: ObjectIdentity) -> Result<ObjectIdentity, ObjectError> {
        self.require(id, Capability::Duplicate)?;
        let record = self.record(id)?;
        if record.kind != ObjectType::Brush {
            return Err(ObjectError::Unsupported);
        }
        let spec = record.brush.ok_or(ObjectError::InvalidValue)?;
        let name = copy_name(&record.name)?;
        self.capture_brush(name, spec)
    }

    /// Opens a new session on a copy of the current pixels.
    ///
    /// The source document stays open. The copy does not record a file path.
    /// History on the copy starts empty. Undo on the source stays on the source.
    pub fn duplicate_artwork(
        &mut self,
        id: ObjectIdentity,
        studio: &mut Studio,
    ) -> Result<ArtworkDuplicate, ObjectError> {
        self.require(id, Capability::Duplicate)?;
        let record = self.record(id)?;
        if record.kind != ObjectType::Artwork {
            return Err(ObjectError::Unsupported);
        }
        let source = record.document.ok_or(ObjectError::MissingDocument)?;
        let name = copy_name(&record.name)?;
        let document: Document = studio
            .session(source)
            .map_err(document_error)?
            .document()
            .clone();
        let document_id = studio.open(document);
        let object = self.insert_artwork(document_id, name)?;
        Ok(ArtworkDuplicate {
            object,
            document: document_id,
            source,
        })
    }

    /// Deletes a brush, or closes an artwork's document and its views.
    pub fn delete(
        &mut self,
        id: ObjectIdentity,
        studio: &mut Studio,
        world: &mut World,
    ) -> Result<Removed, ObjectError> {
        self.require(id, Capability::Delete)?;
        let record = self.record(id)?.clone();
        match record.kind {
            ObjectType::Brush => {
                self.remove(id);
                Ok(Removed::Brush)
            }
            ObjectType::Artwork => {
                let document = record.document.ok_or(ObjectError::MissingDocument)?;
                if !studio.is_open(document) {
                    return Err(ObjectError::MissingDocument);
                }
                let views = world.close_document(document);
                studio.close(document).map_err(document_error)?;
                self.remove(id);
                Ok(Removed::Artwork { document, views })
            }
        }
    }

    /// Opens a view for an artwork whose view is closed.
    ///
    /// When the world already has a view of that document, this associates it
    /// and focuses it instead of opening a second one.
    pub fn show(
        &mut self,
        id: ObjectIdentity,
        world: &mut World,
    ) -> Result<OpenedView, ObjectError> {
        self.require(id, Capability::Show)?;
        let document = self
            .record(id)?
            .document
            .ok_or(ObjectError::MissingDocument)?;
        let existing_view = world.views_of(document).next();
        let existing =
            existing_view.and_then(|view| world.object_for_view(view).map(|object| (object, view)));
        if let Some((object, view)) = existing {
            world.focus(object)?;
            self.record_mut(id)?.view = Some(view);
            return Ok(OpenedView { object, view });
        }
        let opened = world.open_view(document);
        self.record_mut(id)?.view = Some(opened.view);
        Ok(opened)
    }

    /// Closes the associated view. The document and the object stay.
    pub fn close_view(
        &mut self,
        id: ObjectIdentity,
        world: &mut World,
    ) -> Result<ViewId, ObjectError> {
        self.require(id, Capability::CloseView)?;
        let view = self.record(id)?.view.ok_or(ObjectError::Unsupported)?;
        world.close_view(view)?;
        self.record_mut(id)?.view = None;
        Ok(view)
    }

    /// Records the view the window opened for this artwork.
    pub fn set_view(
        &mut self,
        id: ObjectIdentity,
        view: Option<ViewId>,
    ) -> Result<(), ObjectError> {
        let record = self.record_mut(id)?;
        if record.kind != ObjectType::Artwork {
            return Err(ObjectError::Unsupported);
        }
        record.view = view;
        Ok(())
    }

    pub(crate) fn next_id(&self) -> u64 {
        self.next_id
    }

    pub(crate) fn to_stored(&self) -> Vec<StoredObject> {
        self.order
            .iter()
            .filter_map(|id| {
                let slot = self.records.iter().find(|slot| slot.id == *id)?;
                Some(StoredObject {
                    id: id.raw(),
                    kind: slot.record.kind,
                    name: slot.record.name.clone(),
                    document: slot.record.document.map(|id| id.raw()),
                    view: slot.record.view.map(|id| id.raw()),
                    brush: slot.record.brush,
                })
            })
            .collect()
    }

    /// Restores objects without looking at views. Callers bind or check views after.
    pub(crate) fn from_stored(next_id: u64, items: Vec<StoredObject>) -> Result<Self, ObjectError> {
        if next_id == 0 {
            return Err(ObjectError::InvalidValue);
        }
        let mut catalog = Self {
            next_id,
            order: Vec::new(),
            records: Vec::new(),
        };
        for item in items {
            if item.id == 0 || item.id >= next_id {
                return Err(ObjectError::InvalidValue);
            }
            let identity = ObjectIdentity::from_raw(item.id);
            if catalog.order.contains(&identity) {
                return Err(ObjectError::InvalidValue);
            }
            let name = checked_name(item.name)?;
            let record = match item.kind {
                ObjectType::Artwork => {
                    if item.brush.is_some() || item.document.is_none() {
                        return Err(ObjectError::InvalidValue);
                    }
                    Record {
                        kind: ObjectType::Artwork,
                        name,
                        document: item.document.map(DocumentId::from_raw),
                        view: item.view.map(ViewId::from_raw),
                        brush: None,
                    }
                }
                ObjectType::Brush => {
                    if item.document.is_some() || item.view.is_some() {
                        return Err(ObjectError::InvalidValue);
                    }
                    let brush = item.brush.ok_or(ObjectError::InvalidValue)?;
                    brush.validate()?;
                    Record {
                        kind: ObjectType::Brush,
                        name,
                        document: None,
                        view: None,
                        brush: Some(brush),
                    }
                }
            };
            catalog.order.push(identity);
            catalog.records.push(RecordSlot {
                id: identity,
                record,
            });
        }
        Ok(catalog)
    }

    /// One artwork per open document, with no view yet.
    pub(crate) fn artwork_for_documents(
        studio: &Studio,
        names: &[(DocumentId, String)],
    ) -> Result<Self, ObjectError> {
        let mut catalog = Self::new();
        for id in studio.documents() {
            let name = names
                .iter()
                .find(|(document, _)| *document == id)
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| format!("Document {}", id.raw()));
            catalog.insert_artwork(id, name)?;
        }
        Ok(catalog)
    }

    /// Points each artwork at the first view of its document, when one is open.
    pub(crate) fn bind_open_views(&mut self, world: &World) {
        let pairs: Vec<_> = self
            .records
            .iter()
            .filter_map(|slot| {
                let document = slot.record.document?;
                Some((slot.id, document))
            })
            .collect();
        for (id, document) in pairs {
            if let Some(view) = world.views_of(document).next()
                && let Some(slot) = self.records.iter_mut().find(|slot| slot.id == id)
                && slot.record.view.is_none()
            {
                slot.record.view = Some(view);
            }
        }
    }

    /// Every open document has one artwork, and each stored view still exists.
    pub(crate) fn check_open(&self, studio: &Studio, world: &World) -> Result<(), ObjectError> {
        let documents: Vec<_> = studio.documents().collect();
        if documents.len()
            != self
                .records
                .iter()
                .filter(|slot| slot.record.kind == ObjectType::Artwork)
                .count()
        {
            return Err(ObjectError::InvalidValue);
        }
        for document in documents {
            let Some(id) = self.artwork_for(document) else {
                return Err(ObjectError::InvalidValue);
            };
            if let Some(view) = self.view(id)?
                && world.document_for_view(view) != Some(document)
            {
                return Err(ObjectError::InvalidValue);
            }
        }
        Ok(())
    }

    fn properties(&self, record: &Record, studio: &Studio) -> Result<Vec<Property>, ObjectError> {
        let mut properties = vec![Property {
            id: PropertyId::Name,
            label: "Name",
            value: PropertyValue::Text(record.name.clone()),
            editable: true,
        }];
        match record.kind {
            ObjectType::Artwork => {
                let document = record.document.ok_or(ObjectError::MissingDocument)?;
                let session = studio.session(document).map_err(document_error)?;
                let image = session.document();
                let layers = image
                    .layer_ids()
                    .filter_map(|id| image.layer_name(id).ok())
                    .collect::<Vec<_>>()
                    .join(", ");
                properties.push(Property {
                    id: PropertyId::Width,
                    label: "Width",
                    value: PropertyValue::Integer(image.width()),
                    editable: false,
                });
                properties.push(Property {
                    id: PropertyId::Height,
                    label: "Height",
                    value: PropertyValue::Integer(image.height()),
                    editable: false,
                });
                properties.push(Property {
                    id: PropertyId::Layers,
                    label: "Layers",
                    value: PropertyValue::Text(layers),
                    editable: false,
                });
            }
            ObjectType::Brush => {
                let spec = record.brush.ok_or(ObjectError::InvalidValue)?;
                properties.push(Property {
                    id: PropertyId::Size,
                    label: "Size",
                    value: PropertyValue::Number(spec.size),
                    editable: true,
                });
                properties.push(Property {
                    id: PropertyId::Opacity,
                    label: "Opacity",
                    value: PropertyValue::Number(spec.opacity),
                    editable: true,
                });
                properties.push(Property {
                    id: PropertyId::Color,
                    label: "Color",
                    value: PropertyValue::Color(spec.color),
                    editable: true,
                });
            }
        }
        Ok(properties)
    }

    fn require(&self, id: ObjectIdentity, capability: Capability) -> Result<(), ObjectError> {
        let capabilities = self.capabilities(id)?;
        if capabilities.contains(&capability) {
            Ok(())
        } else {
            Err(ObjectError::Unsupported)
        }
    }

    fn push(&mut self, record: Record) -> ObjectIdentity {
        let id = ObjectIdentity(self.next_id);
        self.next_id = self.next_id.checked_add(1).expect("object ids exhausted");
        self.order.push(id);
        self.records.push(RecordSlot { id, record });
        id
    }

    fn remove(&mut self, id: ObjectIdentity) {
        self.order.retain(|open| *open != id);
        self.records.retain(|slot| slot.id != id);
    }

    fn record(&self, id: ObjectIdentity) -> Result<&Record, ObjectError> {
        self.records
            .iter()
            .find(|slot| slot.id == id)
            .map(|slot| &slot.record)
            .ok_or(ObjectError::Unknown)
    }

    fn record_mut(&mut self, id: ObjectIdentity) -> Result<&mut Record, ObjectError> {
        self.records
            .iter_mut()
            .find(|slot| slot.id == id)
            .map(|slot| &mut slot.record)
            .ok_or(ObjectError::Unknown)
    }
}

fn checked_name(name: String) -> Result<String, ObjectError> {
    if name.is_empty() || name.chars().all(char::is_whitespace) {
        return Err(ObjectError::EmptyName);
    }
    if name.chars().count() > MAX_NAME {
        return Err(ObjectError::NameTooLong);
    }
    if name.chars().any(char::is_control) {
        return Err(ObjectError::InvalidValue);
    }
    Ok(name)
}

fn copy_name(name: &str) -> Result<String, ObjectError> {
    checked_name(format!("{name} copy"))
}

fn document_error(error: StudioError) -> ObjectError {
    match error {
        StudioError::UnknownDocument => ObjectError::MissingDocument,
        StudioError::Engine(_) => ObjectError::MissingDocument,
    }
}

/// One object in a studio snapshot.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StoredObject {
    pub id: u64,
    pub kind: ObjectType,
    pub name: String,
    pub document: Option<u64>,
    pub view: Option<u64>,
    pub brush: Option<BrushSpec>,
}
