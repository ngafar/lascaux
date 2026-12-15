//! Bounded workspace of floating objects.
//!
//! A [`World`] records where each object sits, how they stack, which one is
//! focused, and which one owns the pointer. It does not draw, and it does not
//! own pixels. A [`ViewId`] names one view of a [`DocumentId`]. The numbers come
//! from different sequences. This model can hold more than one view of a
//! document. The window opens one view per painting until a later step shows
//! several live views of the same painting.
//!
//! The fields are plain data: ids, rectangles, booleans, and enums. Nothing here
//! is an egui type or a GPU handle. The studio snapshot stores this model.

use serde::{Deserialize, Serialize};

use crate::DocumentId;

/// Height of the grabbable title strip, in workspace points.
pub const TITLE_BAR: f32 = 28.0;

/// How close an edge must be, in workspace points, before it snaps.
pub const SNAP_DISTANCE: f32 = 8.0;

const MARGIN: f32 = 12.0;
const CASCADE: f32 = 28.0;
const FRAME_PAD: f32 = 4.0;
/// Matches the toolbar button, so six tools fit without a resize.
const TOOL_BUTTON: f32 = 28.0;
const TOOL_ROWS: f32 = 6.0;
const TOOL_GAP: f32 = 4.0;
const TOOLBAR_CONTENT_HEIGHT: f32 = TOOL_ROWS * TOOL_BUTTON + (TOOL_ROWS - 1.0) * TOOL_GAP;
const TOOLBAR_WIDTH: f32 = 44.0;
const TOOLBAR_HEIGHT: f32 = TITLE_BAR + TOOLBAR_CONTENT_HEIGHT + FRAME_PAD;
/// One row of the brush sliders and the color control, under the title.
const OPTIONS_CONTENT_HEIGHT: f32 = 36.0;
const OPTIONS_HEIGHT: f32 = TITLE_BAR + OPTIONS_CONTENT_HEIGHT + FRAME_PAD;
const OPTIONS_MIN_WIDTH: f32 = 420.0;
const LAYERS_WIDTH: f32 = 220.0;
const INSPECTOR_WIDTH: f32 = 260.0;
const INSPECTOR_HEIGHT: f32 = 280.0;

/// One floating object in the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectId(u64);

impl ObjectId {
    pub fn raw(self) -> u64 {
        self.0
    }
}

/// One view of a painting.
///
/// Distinct from [`DocumentId`]. Closing a view does not close the document.
/// Closing the document removes every view that showed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ViewId(u64);

impl ViewId {
    pub fn raw(self) -> u64 {
        self.0
    }

    pub fn from_raw(raw: u64) -> Self {
        Self(raw)
    }
}

/// What a floating object is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectRole {
    Toolbar,
    ToolOptions,
    Layers,
    Inspector,
    Artwork,
}

/// A point in workspace coordinates. The origin is the top-left of the area
/// under the menu, not the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldPoint {
    pub x: f32,
    pub y: f32,
}

/// An axis-aligned rectangle in workspace coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl WorldRect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn left(self) -> f32 {
        self.x
    }

    pub fn right(self) -> f32 {
        self.x + self.width
    }

    pub fn top(self) -> f32 {
        self.y
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub fn contains(self, point: WorldPoint) -> bool {
        point.x >= self.x && point.y >= self.y && point.x < self.right() && point.y < self.bottom()
    }

    pub fn intersects(self, other: Self) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    fn translated(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }

    fn inset(self, margin: f32) -> Self {
        if self.width <= margin * 2.0 || self.height <= margin * 2.0 {
            return self;
        }
        Self {
            x: self.x + margin,
            y: self.y + margin,
            width: self.width - margin * 2.0,
            height: self.height - margin * 2.0,
        }
    }
}

/// Which edges a resize gesture moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeEdge {
    North,
    South,
    East,
    West,
    NorthEast,
    NorthWest,
    SouthEast,
    SouthWest,
}

impl ResizeEdge {
    fn moves_left(self) -> bool {
        matches!(self, Self::West | Self::NorthWest | Self::SouthWest)
    }

    fn moves_right(self) -> bool {
        matches!(self, Self::East | Self::NorthEast | Self::SouthEast)
    }

    fn moves_top(self) -> bool {
        matches!(self, Self::North | Self::NorthEast | Self::NorthWest)
    }

    fn moves_bottom(self) -> bool {
        matches!(self, Self::South | Self::SouthEast | Self::SouthWest)
    }
}

/// What the pointer is doing to one object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GestureKind {
    /// Drag the title. The document's pixels stay put.
    Move,
    /// Drag an edge. This is not Image → Resize.
    Resize(ResizeEdge),
    /// Paint, select, pan, or zoom inside the view. The frame stays put.
    Content,
}

/// The object that currently owns the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GestureState {
    pub object: ObjectId,
    pub kind: GestureKind,
}

#[derive(Clone, Debug)]
struct Gesture {
    object: ObjectId,
    kind: GestureKind,
    origin: WorldPoint,
    start: WorldRect,
}

/// A view the world just opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenedView {
    pub object: ObjectId,
    pub view: ViewId,
}

/// Failure from a world operation. The objects stay as they were.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WorldError {
    #[error("no such object")]
    UnknownObject,
    #[error("the object is hidden")]
    NotVisible,
    #[error("another gesture owns the pointer")]
    GestureBusy,
    #[error("no gesture is active")]
    NoGesture,
    #[error("no artwork is open")]
    NoArtwork,
}

#[derive(Clone, Debug)]
struct SpatialObject {
    id: ObjectId,
    role: ObjectRole,
    document: Option<DocumentId>,
    view: Option<ViewId>,
    frame: WorldRect,
    visible: bool,
    z: u32,
    focus_eligible: bool,
    maximized: bool,
    restore: Option<WorldRect>,
}

/// The floating windows of one studio.
///
/// Coordinates are local to the workspace under the menu. The world is bounded
/// by [`World::bounds`]. Objects may hang past that edge while their title is
/// still inside. A workspace resize pulls a title back when it would be left
/// fully outside.
#[derive(Clone, Debug)]
pub struct World {
    bounds: WorldRect,
    next_object: u64,
    next_view: u64,
    next_z: u32,
    objects: Vec<SpatialObject>,
    focus: Option<ObjectId>,
    /// The artwork that receives document commands. Layers follow it.
    /// Focusing the toolbar does not change it.
    artwork_focus: Option<ObjectId>,
    gesture: Option<Gesture>,
    /// A persisted field changed. Gestures themselves are not persisted.
    changed: bool,
}

impl World {
    /// Toolbar, tool options, and layers inside `bounds`. No artwork yet.
    pub fn new(bounds: WorldRect) -> Self {
        let mut world = Self {
            bounds,
            next_object: 1,
            next_view: 1,
            next_z: 0,
            objects: Vec::new(),
            focus: None,
            artwork_focus: None,
            gesture: None,
            changed: false,
        };
        world.ensure_chrome();
        world.place_chrome();
        world
    }

    pub fn bounds(&self) -> WorldRect {
        self.bounds
    }

    /// Adopts `bounds`. When the size changes, a title that no longer meets the
    /// workspace is moved back in. Positions the user set are otherwise kept.
    pub fn set_bounds(&mut self, bounds: WorldRect) {
        let resized = (self.bounds.width - bounds.width).abs() > 0.5
            || (self.bounds.height - bounds.height).abs() > 0.5;
        self.bounds = bounds;
        if resized {
            self.recover_offscreen();
            self.changed = true;
        }
    }

    /// Whether frames, visibility, focus, or stack changed since the last take.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub(crate) fn record(&self) -> WorldRecord {
        WorldRecord {
            bounds: record_rect(self.bounds),
            next_object: self.next_object,
            next_view: self.next_view,
            next_z: self.next_z,
            focus: self.focus.map(|id| id.raw()),
            artwork_focus: self.artwork_focus.map(|id| id.raw()),
            objects: self
                .objects
                .iter()
                .map(|object| ObjectRecord {
                    id: object.id.raw(),
                    role: object.role,
                    document: object.document.map(|id| id.raw()),
                    view: object.view.map(|id| id.raw()),
                    frame: record_rect(object.frame),
                    visible: object.visible,
                    z: object.z,
                    focus_eligible: object.focus_eligible,
                    maximized: object.maximized,
                    restore: object.restore.map(record_rect),
                })
                .collect(),
        }
    }

    pub(crate) fn from_record(record: WorldRecord) -> Result<Self, String> {
        if !finite_rect(record.bounds) {
            return Err("studio layout has a frame that is not finite".to_string());
        }
        let mut seen_objects = std::collections::BTreeSet::new();
        let mut seen_views = std::collections::BTreeSet::new();
        let mut toolbar = false;
        let mut options = false;
        let mut layers = false;
        let mut inspector = false;
        for object in &record.objects {
            if !seen_objects.insert(object.id) || object.id == 0 || object.id >= record.next_object
            {
                return Err("studio layout has an invalid object id".to_string());
            }
            if !finite_rect(object.frame) {
                return Err("studio layout has a frame that is not finite".to_string());
            }
            if object.restore.is_some_and(|rect| !finite_rect(rect)) {
                return Err("studio layout has a frame that is not finite".to_string());
            }
            match object.role {
                ObjectRole::Artwork => {
                    let Some(view) = object.view else {
                        return Err("an artwork window is missing its view".to_string());
                    };
                    if object.document.is_none()
                        || view == 0
                        || view >= record.next_view
                        || !seen_views.insert(view)
                    {
                        return Err("an artwork window has an invalid view".to_string());
                    }
                }
                role => {
                    if object.document.is_some() || object.view.is_some() {
                        return Err("a tool window is tied to a painting".to_string());
                    }
                    let slot = match role {
                        ObjectRole::Toolbar => &mut toolbar,
                        ObjectRole::ToolOptions => &mut options,
                        ObjectRole::Layers => &mut layers,
                        ObjectRole::Inspector => &mut inspector,
                        ObjectRole::Artwork => unreachable!(),
                    };
                    if *slot {
                        return Err("studio layout has a duplicate tool window".to_string());
                    }
                    *slot = true;
                }
            }
        }
        if !toolbar || !options || !layers {
            return Err("studio layout is missing a tool window".to_string());
        }
        let mut record = record;
        if !inspector {
            if record.next_object == 0 {
                return Err("studio layout has an invalid object id".to_string());
            }
            let id = record.next_object;
            record.next_object = record
                .next_object
                .checked_add(1)
                .ok_or_else(|| "studio layout has an invalid object id".to_string())?;
            record.next_z = record
                .next_z
                .checked_add(1)
                .ok_or_else(|| "studio layout has an invalid stack".to_string())?;
            let frame = record_rect(chrome_frame(
                ObjectRole::Inspector,
                rect_from(record.bounds),
            ));
            record.objects.push(ObjectRecord {
                id,
                role: ObjectRole::Inspector,
                document: None,
                view: None,
                frame,
                visible: true,
                z: record.next_z,
                focus_eligible: true,
                maximized: false,
                restore: None,
            });
        }
        if record.objects.iter().any(|object| object.z > record.next_z) {
            return Err("studio layout has an invalid stack".to_string());
        }
        let known = |id: Option<u64>| id.is_none_or(|id| seen_objects.contains(&id));
        if !known(record.focus) || !known(record.artwork_focus) {
            return Err("studio layout focus does not match a window".to_string());
        }
        let objects = record
            .objects
            .into_iter()
            .map(|object| SpatialObject {
                id: ObjectId(object.id),
                role: object.role,
                document: object.document.map(DocumentId::from_raw),
                view: object.view.map(ViewId),
                frame: rect_from(object.frame),
                visible: object.visible,
                z: object.z,
                focus_eligible: object.focus_eligible,
                maximized: object.maximized,
                restore: object.restore.map(rect_from),
            })
            .collect();
        Ok(Self {
            bounds: rect_from(record.bounds),
            next_object: record.next_object,
            next_view: record.next_view,
            next_z: record.next_z,
            objects,
            focus: record.focus.map(ObjectId),
            artwork_focus: record.artwork_focus.map(ObjectId),
            gesture: None,
            changed: false,
        })
    }

    pub fn role(&self, id: ObjectId) -> Option<ObjectRole> {
        self.object(id).map(|object| object.role)
    }

    pub fn frame(&self, id: ObjectId) -> Option<WorldRect> {
        self.object(id).map(|object| object.frame)
    }

    pub fn is_visible(&self, id: ObjectId) -> bool {
        self.object(id).is_some_and(|object| object.visible)
    }

    pub fn is_focus_eligible(&self, id: ObjectId) -> Option<bool> {
        self.object(id).map(|object| object.focus_eligible)
    }

    pub fn is_maximized(&self, id: ObjectId) -> bool {
        self.object(id).is_some_and(|object| object.maximized)
    }

    /// Back to front.
    pub fn stack(&self) -> Vec<ObjectId> {
        let mut ordered: Vec<_> = self
            .objects
            .iter()
            .map(|object| (object.z, object.id))
            .collect();
        ordered.sort_by_key(|(z, id)| (*z, id.raw()));
        ordered.into_iter().map(|(_, id)| id).collect()
    }

    pub fn chrome(&self, role: ObjectRole) -> Option<ObjectId> {
        if role == ObjectRole::Artwork {
            return None;
        }
        self.objects
            .iter()
            .find(|object| object.role == role)
            .map(|object| object.id)
    }

    /// Opens another view of `document` and focuses it.
    ///
    /// A second call for the same document is a second view. The window does
    /// not make that call.
    pub fn open_view(&mut self, document: DocumentId) -> OpenedView {
        self.gesture = None;
        let index = self.artwork_count();
        let view = self.mint_view();
        let id = self.mint_object();
        let frame = self.artwork_frame(index);
        let z = self.bump_z();
        self.objects.push(SpatialObject {
            id,
            role: ObjectRole::Artwork,
            document: Some(document),
            view: Some(view),
            frame,
            visible: true,
            z,
            focus_eligible: true,
            maximized: false,
            restore: None,
        });
        self.focus = Some(id);
        self.artwork_focus = Some(id);
        self.changed = true;
        OpenedView { object: id, view }
    }

    pub fn views_of(&self, document: DocumentId) -> impl Iterator<Item = ViewId> + '_ {
        self.objects.iter().filter_map(move |object| {
            (object.document == Some(document))
                .then_some(object.view)
                .flatten()
        })
    }

    pub fn artwork_for(&self, document: DocumentId) -> Option<ObjectId> {
        self.objects
            .iter()
            .find(|object| object.role == ObjectRole::Artwork && object.document == Some(document))
            .map(|object| object.id)
    }

    pub fn view_of(&self, id: ObjectId) -> Option<ViewId> {
        self.object(id).and_then(|object| object.view)
    }

    pub fn object_for_view(&self, view: ViewId) -> Option<ObjectId> {
        self.objects
            .iter()
            .find(|object| object.view == Some(view))
            .map(|object| object.id)
    }

    pub fn document_for_view(&self, view: ViewId) -> Option<DocumentId> {
        self.objects
            .iter()
            .find(|object| object.view == Some(view))
            .and_then(|object| object.document)
    }

    pub fn focused(&self) -> Option<ObjectId> {
        self.focus
    }

    pub fn focused_view(&self) -> Option<ViewId> {
        self.artwork_focus
            .and_then(|id| self.object(id))
            .and_then(|object| object.view)
    }

    /// The document document-commands should address. `None` when no artwork is focused.
    pub fn focused_document(&self) -> Option<DocumentId> {
        self.artwork_focus
            .and_then(|id| self.object(id))
            .and_then(|object| object.document)
    }

    pub fn has_drawn_artwork(&self) -> bool {
        self.objects.iter().any(|object| {
            object.role == ObjectRole::Artwork
                && object.visible
                && object.frame.intersects(self.bounds)
        })
    }

    /// Views whose textures should exist: visible, and meeting the workspace.
    pub fn shown_views(&self) -> Vec<ViewId> {
        self.objects
            .iter()
            .filter(|object| object.visible && object.frame.intersects(self.bounds))
            .filter_map(|object| object.view)
            .collect()
    }

    pub fn set_visible(&mut self, id: ObjectId, visible: bool) -> Result<(), WorldError> {
        let object = self.object_mut(id).ok_or(WorldError::UnknownObject)?;
        object.visible = visible;
        if !visible {
            self.note_hidden(id);
        }
        self.changed = true;
        Ok(())
    }

    pub fn focus(&mut self, id: ObjectId) -> Result<(), WorldError> {
        let role = {
            let object = self.object(id).ok_or(WorldError::UnknownObject)?;
            if !object.visible {
                return Err(WorldError::NotVisible);
            }
            if !object.focus_eligible {
                return Err(WorldError::NotVisible);
            }
            object.role
        };
        self.raise(id);
        self.focus = Some(id);
        if role == ObjectRole::Artwork {
            self.artwork_focus = Some(id);
        }
        self.changed = true;
        Ok(())
    }

    /// Topmost visible object whose frame contains `point`.
    pub fn hit(&self, point: WorldPoint) -> Option<ObjectId> {
        self.objects
            .iter()
            .filter(|object| object.visible && object.frame.contains(point))
            .max_by_key(|object| object.z)
            .map(|object| object.id)
    }

    /// The gesture owner while a gesture is active, otherwise [`Self::hit`].
    pub fn pointer_target(&self, point: WorldPoint) -> Option<ObjectId> {
        if let Some(gesture) = &self.gesture {
            return Some(gesture.object);
        }
        self.hit(point)
    }

    pub fn gesture(&self) -> Option<GestureState> {
        self.gesture.as_ref().map(|gesture| GestureState {
            object: gesture.object,
            kind: gesture.kind,
        })
    }

    pub fn begin_gesture(
        &mut self,
        id: ObjectId,
        kind: GestureKind,
        pointer: WorldPoint,
    ) -> Result<(), WorldError> {
        if let Some(gesture) = &self.gesture {
            if gesture.object == id && gesture.kind == kind {
                return Ok(());
            }
            return Err(WorldError::GestureBusy);
        }
        let frame = {
            let object = self.object(id).ok_or(WorldError::UnknownObject)?;
            if !object.visible {
                return Err(WorldError::NotVisible);
            }
            object.frame
        };
        self.gesture = Some(Gesture {
            object: id,
            kind,
            origin: pointer,
            start: frame,
        });
        Ok(())
    }

    /// Applies the pointer to the active gesture, measured from where it began.
    pub fn update_gesture(&mut self, pointer: WorldPoint) -> Result<(), WorldError> {
        let Some(gesture) = &self.gesture else {
            return Err(WorldError::NoGesture);
        };
        let id = gesture.object;
        let kind = gesture.kind;
        let start = gesture.start;
        let dx = pointer.x - gesture.origin.x;
        let dy = pointer.y - gesture.origin.y;
        if kind == GestureKind::Content {
            return Ok(());
        }
        let role = self.object(id).ok_or(WorldError::UnknownObject)?.role;
        let (xs, ys) = guide_axes(&self.objects, &self.bounds, id);
        let frame = match kind {
            GestureKind::Content => start,
            GestureKind::Move => snap_move(start.translated(dx, dy), &xs, &ys),
            GestureKind::Resize(edge) => {
                let minimum = minimum_size(role);
                let desired = resize_frame(start, dx, dy, edge, minimum);
                enforce_minimum(snap_resize(desired, &xs, &ys, edge), edge, minimum)
            }
        };
        let object = self.object_mut(id).ok_or(WorldError::UnknownObject)?;
        object.frame = frame;
        object.maximized = false;
        object.restore = None;
        self.changed = true;
        Ok(())
    }

    pub fn end_gesture(&mut self) {
        self.gesture = None;
    }

    /// Removes one view. The document is untouched. Other views stay.
    pub fn close_view(&mut self, view: ViewId) -> Result<(), WorldError> {
        let id = self
            .object_for_view(view)
            .ok_or(WorldError::UnknownObject)?;
        self.remove_object(id);
        self.changed = true;
        Ok(())
    }

    /// Removes every view of `document`. Returns the view ids that were removed.
    pub fn close_document(&mut self, document: DocumentId) -> Vec<ViewId> {
        let doomed: Vec<_> = self
            .objects
            .iter()
            .filter(|object| object.document == Some(document))
            .map(|object| (object.id, object.view))
            .collect();
        let views = doomed.iter().filter_map(|(_, view)| *view).collect();
        for (id, _) in doomed {
            self.remove_object(id);
        }
        self.changed = true;
        views
    }

    pub fn restore_tools(&mut self) {
        let tools = [
            ObjectRole::Toolbar,
            ObjectRole::ToolOptions,
            ObjectRole::Layers,
            ObjectRole::Inspector,
        ];
        let ids: Vec<_> = tools.iter().filter_map(|role| self.chrome(*role)).collect();
        let bounds = self.bounds;
        for id in ids {
            if let Some(object) = self.object_mut(id) {
                object.visible = true;
                park_title_inside(&mut object.frame, bounds);
            }
        }
        self.changed = true;
    }

    /// Puts every remaining object back on the default layout and shows tools.
    pub fn reset_layout(&mut self) {
        self.gesture = None;
        self.ensure_chrome();
        self.place_chrome();
        let mut artworks: Vec<_> = self
            .objects
            .iter()
            .filter(|object| object.role == ObjectRole::Artwork)
            .map(|object| (object.view.map(|view| view.raw()).unwrap_or(0), object.id))
            .collect();
        artworks.sort_by_key(|(order, id)| (*order, id.raw()));
        for (index, (_, id)) in artworks.into_iter().enumerate() {
            let frame = self.artwork_frame(index);
            if let Some(object) = self.object_mut(id) {
                object.frame = frame;
                object.visible = true;
                object.maximized = false;
                object.restore = None;
            }
        }
        for role in [
            ObjectRole::Toolbar,
            ObjectRole::ToolOptions,
            ObjectRole::Layers,
            ObjectRole::Inspector,
        ] {
            if let Some(id) = self.chrome(role)
                && let Some(object) = self.object_mut(id)
            {
                object.visible = true;
            }
        }
        self.changed = true;
    }

    /// Raises the focused artwork, or the top one, and parks its title inside.
    pub fn focus_artwork(&mut self) -> Result<(), WorldError> {
        let id = self
            .artwork_focus
            .filter(|&id| {
                self.object(id)
                    .is_some_and(|object| object.role == ObjectRole::Artwork)
            })
            .or_else(|| self.any_artwork())
            .ok_or(WorldError::NoArtwork)?;
        self.reveal(id)?;
        self.focus(id)?;
        self.changed = true;
        Ok(())
    }

    /// Toggles the focused artwork between its frame and the whole workspace.
    pub fn maximize_artwork(&mut self) -> Result<(), WorldError> {
        self.focus_artwork()?;
        let id = self.artwork_focus.ok_or(WorldError::NoArtwork)?;
        let bounds = self.bounds.inset(MARGIN);
        let object = self.object_mut(id).ok_or(WorldError::UnknownObject)?;
        if object.maximized {
            if let Some(frame) = object.restore.take() {
                object.frame = frame;
            }
            object.maximized = false;
        } else {
            object.restore = Some(object.frame);
            object.frame = bounds;
            object.maximized = true;
        }
        self.changed = true;
        Ok(())
    }

    fn reveal(&mut self, id: ObjectId) -> Result<(), WorldError> {
        let bounds = self.bounds;
        let object = self.object_mut(id).ok_or(WorldError::UnknownObject)?;
        object.visible = true;
        park_title_inside(&mut object.frame, bounds);
        Ok(())
    }

    fn ensure_chrome(&mut self) {
        for role in [
            ObjectRole::Toolbar,
            ObjectRole::ToolOptions,
            ObjectRole::Layers,
            ObjectRole::Inspector,
        ] {
            if self.chrome(role).is_none() {
                let id = self.mint_object();
                let z = self.bump_z();
                self.objects.push(SpatialObject {
                    id,
                    role,
                    document: None,
                    view: None,
                    frame: WorldRect::new(0.0, 0.0, 1.0, 1.0),
                    visible: true,
                    z,
                    focus_eligible: true,
                    maximized: false,
                    restore: None,
                });
            }
        }
    }

    fn place_chrome(&mut self) {
        let bounds = self.bounds;
        let toolbar = chrome_frame(ObjectRole::Toolbar, bounds);
        let options = chrome_frame(ObjectRole::ToolOptions, bounds);
        let layers = chrome_frame(ObjectRole::Layers, bounds);
        let inspector = chrome_frame(ObjectRole::Inspector, bounds);
        for (role, frame) in [
            (ObjectRole::Toolbar, toolbar),
            (ObjectRole::ToolOptions, options),
            (ObjectRole::Layers, layers),
            (ObjectRole::Inspector, inspector),
        ] {
            if let Some(id) = self.chrome(role)
                && let Some(object) = self.object_mut(id)
            {
                object.frame = frame;
                object.maximized = false;
                object.restore = None;
            }
        }
    }

    fn artwork_frame(&self, index: usize) -> WorldRect {
        let slot = content_slot(self.bounds);
        let mut frame = slot.translated(CASCADE * index as f32, CASCADE * index as f32);
        park_title_inside(&mut frame, self.bounds);
        frame
    }

    fn artwork_count(&self) -> usize {
        self.objects
            .iter()
            .filter(|object| object.role == ObjectRole::Artwork)
            .count()
    }

    fn any_artwork(&self) -> Option<ObjectId> {
        self.objects
            .iter()
            .filter(|object| object.role == ObjectRole::Artwork)
            .max_by_key(|object| object.z)
            .map(|object| object.id)
    }

    fn top_visible_artwork(&self) -> Option<ObjectId> {
        self.objects
            .iter()
            .filter(|object| object.role == ObjectRole::Artwork && object.visible)
            .max_by_key(|object| object.z)
            .map(|object| object.id)
    }

    fn recover_offscreen(&mut self) {
        let bounds = self.bounds;
        for object in &mut self.objects {
            let title = title_rect(object.frame);
            if title.intersects(bounds) {
                continue;
            }
            if title.right() <= bounds.x || title.x >= bounds.right() {
                object.frame.x = bounds.x + MARGIN;
            }
            if title.bottom() <= bounds.y || title.y >= bounds.bottom() {
                object.frame.y = bounds.y + MARGIN;
            }
        }
    }

    fn note_hidden(&mut self, id: ObjectId) {
        if self.focus == Some(id) {
            self.focus = None;
        }
        if self.artwork_focus == Some(id) {
            self.artwork_focus = None;
        }
        if self
            .gesture
            .as_ref()
            .is_some_and(|gesture| gesture.object == id)
        {
            self.gesture = None;
        }
        self.fill_artwork_focus();
    }

    fn remove_object(&mut self, id: ObjectId) {
        self.objects.retain(|object| object.id != id);
        self.note_hidden(id);
    }

    fn fill_artwork_focus(&mut self) {
        let still_there = self.artwork_focus.is_some_and(|id| {
            self.object(id)
                .is_some_and(|object| object.visible && object.role == ObjectRole::Artwork)
        });
        if !still_there {
            self.artwork_focus = self.top_visible_artwork();
        }
        if self.focus.is_none() {
            self.focus = self.artwork_focus;
        }
    }

    fn raise(&mut self, id: ObjectId) {
        let z = self.bump_z();
        if let Some(object) = self.object_mut(id) {
            object.z = z;
        }
    }

    fn bump_z(&mut self) -> u32 {
        self.next_z = self.next_z.checked_add(1).expect("stack order exhausted");
        self.next_z
    }

    fn mint_object(&mut self) -> ObjectId {
        let id = ObjectId(self.next_object);
        self.next_object = self
            .next_object
            .checked_add(1)
            .expect("object ids exhausted");
        id
    }

    fn mint_view(&mut self) -> ViewId {
        let id = ViewId(self.next_view);
        self.next_view = self.next_view.checked_add(1).expect("view ids exhausted");
        id
    }

    fn object(&self, id: ObjectId) -> Option<&SpatialObject> {
        self.objects.iter().find(|object| object.id == id)
    }

    fn object_mut(&mut self, id: ObjectId) -> Option<&mut SpatialObject> {
        self.objects.iter_mut().find(|object| object.id == id)
    }
}

fn title_rect(frame: WorldRect) -> WorldRect {
    WorldRect {
        x: frame.x,
        y: frame.y,
        width: frame.width.min(64.0),
        height: TITLE_BAR.min(frame.height),
    }
}

fn park_title_inside(frame: &mut WorldRect, bounds: WorldRect) {
    let title_w = frame.width.min(64.0);
    let title_h = TITLE_BAR.min(frame.height);
    if frame.x < bounds.x {
        frame.x = bounds.x + MARGIN;
    }
    if frame.y < bounds.y {
        frame.y = bounds.y + MARGIN;
    }
    if frame.x + title_w > bounds.right() {
        frame.x = (bounds.right() - title_w - MARGIN).max(bounds.x);
    }
    if frame.y + title_h > bounds.bottom() {
        frame.y = (bounds.bottom() - title_h - MARGIN).max(bounds.y);
    }
}

fn chrome_frame(role: ObjectRole, bounds: WorldRect) -> WorldRect {
    match role {
        ObjectRole::Toolbar => WorldRect::new(MARGIN, MARGIN, TOOLBAR_WIDTH, TOOLBAR_HEIGHT),
        ObjectRole::ToolOptions => {
            let x = MARGIN + TOOLBAR_WIDTH + MARGIN;
            let width = (bounds.width - x - MARGIN - LAYERS_WIDTH - MARGIN).max(OPTIONS_MIN_WIDTH);
            WorldRect::new(x, MARGIN, width, OPTIONS_HEIGHT)
        }
        ObjectRole::Layers => {
            let x = (bounds.width - MARGIN - LAYERS_WIDTH).max(MARGIN);
            let height = (bounds.height - MARGIN * 2.0).max(120.0);
            WorldRect::new(x, MARGIN, LAYERS_WIDTH, height)
        }
        ObjectRole::Inspector => {
            let y = (bounds.bottom() - MARGIN - INSPECTOR_HEIGHT).max(MARGIN);
            WorldRect::new(MARGIN, y, INSPECTOR_WIDTH, INSPECTOR_HEIGHT)
        }
        ObjectRole::Artwork => content_slot(bounds),
    }
}

fn content_slot(bounds: WorldRect) -> WorldRect {
    let x = MARGIN + TOOLBAR_WIDTH + MARGIN;
    let y = MARGIN + OPTIONS_HEIGHT + MARGIN;
    let right = (bounds.width - MARGIN - LAYERS_WIDTH - MARGIN).max(x + 180.0);
    let bottom = (bounds.height - MARGIN).max(y + 140.0);
    WorldRect::new(x, y, right - x, bottom - y)
}

fn minimum_size(role: ObjectRole) -> (f32, f32) {
    match role {
        ObjectRole::Toolbar => (TOOLBAR_WIDTH, TOOLBAR_HEIGHT),
        ObjectRole::ToolOptions => (OPTIONS_MIN_WIDTH, OPTIONS_HEIGHT),
        ObjectRole::Layers => (160.0, 120.0),
        ObjectRole::Inspector => (220.0, 180.0),
        ObjectRole::Artwork => (180.0, 140.0),
    }
}

fn resize_frame(
    start: WorldRect,
    dx: f32,
    dy: f32,
    edge: ResizeEdge,
    minimum: (f32, f32),
) -> WorldRect {
    let mut frame = start;
    if edge.moves_left() {
        frame.x += dx;
        frame.width -= dx;
    }
    if edge.moves_right() {
        frame.width += dx;
    }
    if edge.moves_top() {
        frame.y += dy;
        frame.height -= dy;
    }
    if edge.moves_bottom() {
        frame.height += dy;
    }
    enforce_minimum(frame, edge, minimum)
}

fn enforce_minimum(mut frame: WorldRect, edge: ResizeEdge, minimum: (f32, f32)) -> WorldRect {
    let (min_w, min_h) = minimum;
    if frame.width < min_w {
        if edge.moves_left() {
            frame.x -= min_w - frame.width;
        }
        frame.width = min_w;
    }
    if frame.height < min_h {
        if edge.moves_top() {
            frame.y -= min_h - frame.height;
        }
        frame.height = min_h;
    }
    frame
}

fn guide_axes(
    objects: &[SpatialObject],
    bounds: &WorldRect,
    ignore: ObjectId,
) -> (Vec<f32>, Vec<f32>) {
    let mut xs = vec![bounds.left(), bounds.right()];
    let mut ys = vec![bounds.top(), bounds.bottom()];
    for object in objects {
        if object.id == ignore || !object.visible {
            continue;
        }
        xs.push(object.frame.left());
        xs.push(object.frame.right());
        ys.push(object.frame.top());
        ys.push(object.frame.bottom());
    }
    (xs, ys)
}

fn snap_move(rect: WorldRect, xs: &[f32], ys: &[f32]) -> WorldRect {
    let dx = best_correction(&[rect.left(), rect.right()], xs);
    let dy = best_correction(&[rect.top(), rect.bottom()], ys);
    rect.translated(dx, dy)
}

fn snap_resize(rect: WorldRect, xs: &[f32], ys: &[f32], edge: ResizeEdge) -> WorldRect {
    let mut rect = rect;
    if edge.moves_left() {
        let corr = best_correction(&[rect.left()], xs);
        rect.x += corr;
        rect.width -= corr;
    } else if edge.moves_right() {
        rect.width += best_correction(&[rect.right()], xs);
    }
    if edge.moves_top() {
        let corr = best_correction(&[rect.top()], ys);
        rect.y += corr;
        rect.height -= corr;
    } else if edge.moves_bottom() {
        rect.height += best_correction(&[rect.bottom()], ys);
    }
    rect
}

fn best_correction(edges: &[f32], guides: &[f32]) -> f32 {
    let mut best_dist = SNAP_DISTANCE + 1.0;
    let mut correction = 0.0;
    for edge in edges {
        for guide in guides {
            let delta = guide - edge;
            let dist = delta.abs();
            if dist <= SNAP_DISTANCE && dist < best_dist {
                best_dist = dist;
                correction = delta;
            }
        }
    }
    correction
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorldRecord {
    pub bounds: RectRecord,
    pub next_object: u64,
    pub next_view: u64,
    pub next_z: u32,
    pub focus: Option<u64>,
    pub artwork_focus: Option<u64>,
    pub objects: Vec<ObjectRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ObjectRecord {
    pub id: u64,
    pub role: ObjectRole,
    pub document: Option<u64>,
    pub view: Option<u64>,
    pub frame: RectRecord,
    pub visible: bool,
    pub z: u32,
    pub focus_eligible: bool,
    pub maximized: bool,
    pub restore: Option<RectRecord>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RectRecord {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

fn record_rect(rect: WorldRect) -> RectRecord {
    RectRecord {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    }
}

fn rect_from(rect: RectRecord) -> WorldRect {
    WorldRect::new(rect.x, rect.y, rect.width, rect.height)
}

fn finite_rect(rect: RectRecord) -> bool {
    rect.x.is_finite()
        && rect.y.is_finite()
        && rect.width.is_finite()
        && rect.height.is_finite()
        && rect.width > 0.0
        && rect.height > 0.0
}
