//! Commands, sessions, and history.

use std::fmt;
use std::mem::replace;

use lascaux_core::{
    combine, full as full_mask, gaussian_blur, invert, polygon, rectangle, resize,
    retained_mask_bytes, retained_pixel_bytes, rotate_clockwise,
};
use serde::de::{MapAccess, Visitor};
use serde::{Deserializer, Serialize, de};
use thiserror::Error;

pub use lascaux_core::{
    CoverageMask, Document, DocumentError, LayerId, MAX_PIXELS, Opacity, PaintError, PngError,
    PreviewPatch, ProjectError, Rgba, Selection, SelectionError, SelectionMode, SharedLayer,
    Stroke, StrokePreview, StrokeStyle, StrokeTool, document_from_png, document_from_project,
    paint_stroke, png_bytes, png_preserves_layers, project_bytes, raster_from_png,
};

/// Failure from running or parsing a command.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum EngineError {
    #[error(transparent)]
    Document(#[from] DocumentError),
    #[error("degrees must be a finite multiple of 90")]
    InvalidDegrees,
    #[error("history is empty")]
    EmptyHistory,
    #[error("invalid command json: {0}")]
    InvalidCommand(String),
    #[error(transparent)]
    Paint(#[from] PaintError),
    #[error(transparent)]
    Selection(#[from] SelectionError),
}

/// One edit, or a request to undo or redo.
///
/// JSON is one object with a `type` field of `resize`, `rotate`, `gaussian_blur`,
/// `add_layer`, `delete_layer`, `duplicate_layer`, `rename_layer`, `move_layer`,
/// `set_layer_visibility`, `set_layer_opacity`, `insert_raster_layer` (optional
/// `opacity`, default 1), `paint_stroke`,
/// `select_rectangle`, `select_polygon`, `select_all`, `deselect`, `invert_selection`,
/// `undo`, or `redo`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    Resize {
        width: u32,
        height: u32,
    },
    Rotate {
        degrees: f32,
    },
    GaussianBlur {
        radius: f32,
    },
    AddLayer,
    DeleteLayer {
        #[serde(with = "layer_id")]
        id: LayerId,
    },
    DuplicateLayer {
        #[serde(with = "layer_id")]
        id: LayerId,
    },
    RenameLayer {
        #[serde(with = "layer_id")]
        id: LayerId,
        name: String,
    },
    MoveLayer {
        #[serde(with = "layer_id")]
        id: LayerId,
        index: u32,
    },
    SetLayerVisibility {
        #[serde(with = "layer_id")]
        id: LayerId,
        visible: bool,
    },
    SetLayerOpacity {
        #[serde(with = "layer_id")]
        id: LayerId,
        opacity: f32,
    },
    /// Places one layer above `above`. `pixels` are `[r, g, b, a]` in row-major order.
    /// `(x, y)` is the document position of source pixel `(0, 0)`.
    InsertRasterLayer {
        #[serde(with = "layer_id")]
        above: LayerId,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        pixels: Vec<[u8; 4]>,
        name: String,
        /// Layer opacity from 0 through 1. Omitted JSON means fully opaque.
        #[serde(skip_serializing_if = "layer_opacity_is_opaque")]
        opacity: f32,
    },
    /// One whole stroke. `tool` is `brush` or `eraser`. A brush requires `color`
    /// as `[r, g, b]`. `points` are `[x, y]` document coordinates.
    PaintStroke {
        #[serde(with = "layer_id")]
        id: LayerId,
        #[serde(with = "stroke_tool")]
        tool: StrokeTool,
        #[serde(skip_serializing_if = "Option::is_none")]
        color: Option<[u8; 3]>,
        size: f32,
        opacity: f32,
        points: Vec<[f32; 2]>,
    },
    /// `mode` is `replace`, `add`, `subtract`, or `intersect`.
    SelectRectangle {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        mode: SelectionMode,
    },
    /// `points` are `[x, y]` document coordinates. The path closes from the last
    /// point to the first. `mode` is `replace`, `add`, `subtract`, or `intersect`.
    SelectPolygon {
        points: Vec<[f32; 2]>,
        mode: SelectionMode,
    },
    SelectAll,
    Deselect,
    InvertSelection,
    Undo,
    Redo,
}

/// Reads and writes [`LayerId`] as the JSON number from [`LayerId::raw`].
mod layer_id {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::LayerId;

    pub fn serialize<S>(id: &LayerId, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        id.raw().serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<LayerId, D::Error>
    where
        D: Deserializer<'de>,
    {
        u64::deserialize(deserializer).map(LayerId::from_raw)
    }
}

mod stroke_tool {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::StrokeTool;

    pub fn serialize<S>(tool: &StrokeTool, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match tool {
            StrokeTool::Brush => "brush",
            StrokeTool::Eraser => "eraser",
        }
        .serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<StrokeTool, D::Error>
    where
        D: Deserializer<'de>,
    {
        match String::deserialize(deserializer)?.as_str() {
            "brush" => Ok(StrokeTool::Brush),
            "eraser" => Ok(StrokeTool::Eraser),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["brush", "eraser"],
            )),
        }
    }
}

/// Parses one command object.
///
/// Unknown, missing, and duplicate fields, an unknown `type`, and a
/// non-object all return [`EngineError::InvalidCommand`]. Parsing reads the
/// `type` tag first, then streams the matching variant's fields straight from
/// the input, so an `insert_raster_layer`'s pixels are read while bounded by
/// [`MAX_PIXELS`] instead of first materializing a generic JSON tree.
pub fn command_from_json(json: &str) -> Result<Command, EngineError> {
    let tag = command_tag(json).map_err(invalid_command)?;
    build_command(&tag, json)
}

/// Reads a command object's `type` tag, skipping the other fields.
///
/// The tag selects the variant that [`build_command`] parses next. Skipping a
/// field does not materialize it, so a raster's pixels are never buffered in
/// an intermediate tree; [`build_command`] reads them straight into the vector
/// [`pixels`] bounds.
fn command_tag(json: &str) -> Result<String, serde_json::Error> {
    struct Tag;

    impl<'de> Visitor<'de> for Tag {
        type Value = String;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("a command object with a type field")
        }

        fn visit_map<A>(self, mut map: A) -> Result<String, A::Error>
        where
            A: MapAccess<'de>,
        {
            // The map must be consumed in full: serde_json's `deserialize_map`
            // checks the object is closed once the visitor returns, so leaving
            // fields unread would read as a trailing comma.
            let mut tag = None;
            while let Some(key) = map.next_key::<String>()? {
                if key == "type" {
                    tag = Some(map.next_value()?);
                } else {
                    map.next_value::<de::IgnoredAny>()?;
                }
            }
            tag.ok_or_else(|| de::Error::missing_field("type"))
        }
    }

    serde_json::Deserializer::from_str(json).deserialize_map(Tag)
}

/// Every [`Command`] variant's `type` value, in declaration order.
///
/// Keep in sync with the enum's `rename_all = "snake_case"` names.
const COMMAND_TAGS: &[&str] = &[
    "resize",
    "rotate",
    "gaussian_blur",
    "add_layer",
    "delete_layer",
    "duplicate_layer",
    "rename_layer",
    "move_layer",
    "set_layer_visibility",
    "set_layer_opacity",
    "insert_raster_layer",
    "paint_stroke",
    "select_rectangle",
    "select_polygon",
    "select_all",
    "deselect",
    "invert_selection",
    "undo",
    "redo",
];

/// Parses the fields of the variant whose `type` tag is `tag`.
fn build_command(tag: &str, json: &str) -> Result<Command, EngineError> {
    match tag {
        "resize" => Ok(parse_variant::<wire::Resize>(json)?.into()),
        "rotate" => Ok(parse_variant::<wire::Rotate>(json)?.into()),
        "gaussian_blur" => Ok(parse_variant::<wire::GaussianBlur>(json)?.into()),
        "delete_layer" => Ok(parse_variant::<wire::DeleteLayer>(json)?.into()),
        "duplicate_layer" => Ok(parse_variant::<wire::DuplicateLayer>(json)?.into()),
        "rename_layer" => Ok(parse_variant::<wire::RenameLayer>(json)?.into()),
        "move_layer" => Ok(parse_variant::<wire::MoveLayer>(json)?.into()),
        "set_layer_visibility" => Ok(parse_variant::<wire::SetLayerVisibility>(json)?.into()),
        "set_layer_opacity" => Ok(parse_variant::<wire::SetLayerOpacity>(json)?.into()),
        "insert_raster_layer" => Ok(parse_variant::<wire::InsertRasterLayer>(json)?.into()),
        "paint_stroke" => parse_variant::<wire::PaintStroke>(json)?.try_into(),
        "select_rectangle" => Ok(parse_variant::<wire::SelectRectangle>(json)?.into()),
        "select_polygon" => Ok(parse_variant::<wire::SelectPolygon>(json)?.into()),
        "add_layer" => unit_command(json, Command::AddLayer),
        "select_all" => unit_command(json, Command::SelectAll),
        "deselect" => unit_command(json, Command::Deselect),
        "invert_selection" => unit_command(json, Command::InvertSelection),
        "undo" => unit_command(json, Command::Undo),
        "redo" => unit_command(json, Command::Redo),
        other => Err(EngineError::InvalidCommand(unknown_variant(other))),
    }
}

/// Parses one variant's wire shape.
fn parse_variant<T>(json: &str) -> Result<T, EngineError>
where
    T: de::DeserializeOwned,
{
    serde_json::from_str::<T>(json).map_err(invalid_command)
}

/// Parses a unit variant, whose wire shape accepts only the `type` field.
fn unit_command(json: &str, command: Command) -> Result<Command, EngineError> {
    parse_variant::<wire::Unit>(json)?;
    Ok(command)
}

fn invalid_command(error: serde_json::Error) -> EngineError {
    EngineError::InvalidCommand(error.to_string())
}

/// The message serde's internally tagged enum gives for an unknown `type`.
fn unknown_variant(tag: &str) -> String {
    let expected = COMMAND_TAGS
        .iter()
        .map(|tag| format!("`{tag}`"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("unknown variant `{tag}`, expected one of {expected}")
}

/// Reads pixel tuples while bounding the count at [`MAX_PIXELS`], the raster
/// limit the core enforces when a document accepts the raster. The bound
/// keeps an oversized payload from allocating a vector larger than any
/// document could store.
mod pixels {
    use lascaux_core::MAX_PIXELS;
    use serde::Deserializer;
    use serde::de::{SeqAccess, Visitor};
    use std::fmt;

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<[u8; 4]>, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct Bounded;

        impl<'de> Visitor<'de> for Bounded {
            type Value = Vec<[u8; 4]>;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("an array of [r, g, b, a] tuples")
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                // 64_000_000 fits every `usize` this crate builds for.
                let limit = MAX_PIXELS as usize;
                let capacity = seq.size_hint().unwrap_or(0).min(limit);
                let mut pixels = Vec::with_capacity(capacity);
                while let Some(pixel) = seq.next_element()? {
                    if pixels.len() == limit {
                        return Err(<A::Error as serde::de::Error>::custom(format!(
                            "pixels exceed the maximum of {MAX_PIXELS}"
                        )));
                    }
                    pixels.push(pixel);
                }
                Ok(pixels)
            }
        }

        deserializer.deserialize_seq(Bounded)
    }
}

/// Reads the `color` field of a stroke, keeping `null` distinct from absent.
///
/// The color rule depends on `tool`, which serde attributes cannot express,
/// so the check stays explicit in the stroke's conversion: a brush requires
/// `color`, and the eraser does not accept it.
mod paint_stroke {
    use serde::de::value::SeqAccessDeserializer;
    use serde::de::{self, SeqAccess, Visitor};
    use serde::{Deserialize, Deserializer};
    use std::fmt;

    /// The `color` field of a stroke, keeping `null` distinct from absent.
    #[derive(Default)]
    pub enum Color {
        /// The field was not present.
        #[default]
        Absent,
        /// The field was `null`.
        Null,
        /// The field was an `[r, g, b]` array.
        Value([u8; 3]),
    }

    /// Reads the `color` field. Serde only calls this when the field is
    /// present, so [`Color::Absent`] comes from the field's default.
    pub fn deserialize_color<'de, D>(deserializer: D) -> Result<Color, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(ColorVisitor)
    }

    struct ColorVisitor;

    impl<'de> Visitor<'de> for ColorVisitor {
        type Value = Color;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("an [r, g, b] color or null")
        }

        fn visit_seq<A>(self, seq: A) -> Result<Color, A::Error>
        where
            A: SeqAccess<'de>,
        {
            let color = <[u8; 3]>::deserialize(SeqAccessDeserializer::new(seq))?;
            Ok(Color::Value(color))
        }

        fn visit_unit<E>(self) -> Result<Color, E>
        where
            E: de::Error,
        {
            Ok(Color::Null)
        }
    }
}

fn layer_opacity_is_opaque(opacity: &f32) -> bool {
    *opacity == 1.0
}

/// Wire shapes for [`Command`]'s variants.
///
/// Each shape mirrors one variant's fields, and `type` is captured as
/// [`IgnoredAny`] so `deny_unknown_fields` stays strict about the rest.
/// Parsing a variant into its shape streams the fields straight from the
/// input: the internally tagged enum would instead buffer the whole object,
/// including a raster's pixels, before any field deserializer ran.
mod wire {
    use super::{
        Command, EngineError, LayerId, SelectionMode, StrokeTool, layer_id, paint_stroke, pixels,
        stroke_tool,
    };
    use serde::Deserialize;
    use serde::de::IgnoredAny;

    fn default_layer_opacity() -> f32 {
        1.0
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Resize {
        #[serde(rename = "type")]
        _type: IgnoredAny,
        width: u32,
        height: u32,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Rotate {
        #[serde(rename = "type")]
        _type: IgnoredAny,
        degrees: f32,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct GaussianBlur {
        #[serde(rename = "type")]
        _type: IgnoredAny,
        radius: f32,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct DeleteLayer {
        #[serde(rename = "type")]
        _type: IgnoredAny,
        #[serde(with = "layer_id")]
        id: LayerId,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct DuplicateLayer {
        #[serde(rename = "type")]
        _type: IgnoredAny,
        #[serde(with = "layer_id")]
        id: LayerId,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct RenameLayer {
        #[serde(rename = "type")]
        _type: IgnoredAny,
        #[serde(with = "layer_id")]
        id: LayerId,
        name: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MoveLayer {
        #[serde(rename = "type")]
        _type: IgnoredAny,
        #[serde(with = "layer_id")]
        id: LayerId,
        index: u32,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct SetLayerVisibility {
        #[serde(rename = "type")]
        _type: IgnoredAny,
        #[serde(with = "layer_id")]
        id: LayerId,
        visible: bool,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct SetLayerOpacity {
        #[serde(rename = "type")]
        _type: IgnoredAny,
        #[serde(with = "layer_id")]
        id: LayerId,
        opacity: f32,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct InsertRasterLayer {
        #[serde(rename = "type")]
        _type: IgnoredAny,
        #[serde(with = "layer_id")]
        above: LayerId,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        #[serde(deserialize_with = "pixels::deserialize")]
        pixels: Vec<[u8; 4]>,
        name: String,
        #[serde(default = "default_layer_opacity")]
        opacity: f32,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct PaintStroke {
        #[serde(rename = "type")]
        _type: IgnoredAny,
        #[serde(with = "layer_id")]
        id: LayerId,
        #[serde(with = "stroke_tool")]
        tool: StrokeTool,
        #[serde(default, deserialize_with = "paint_stroke::deserialize_color")]
        color: paint_stroke::Color,
        size: f32,
        opacity: f32,
        points: Vec<[f32; 2]>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct SelectRectangle {
        #[serde(rename = "type")]
        _type: IgnoredAny,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        mode: SelectionMode,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct SelectPolygon {
        #[serde(rename = "type")]
        _type: IgnoredAny,
        points: Vec<[f32; 2]>,
        mode: SelectionMode,
    }

    /// A unit variant: only `type` is valid, so any other field is unknown.
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Unit {
        #[serde(rename = "type")]
        _type: IgnoredAny,
    }

    impl From<Resize> for Command {
        fn from(wire: Resize) -> Command {
            Command::Resize {
                width: wire.width,
                height: wire.height,
            }
        }
    }

    impl From<Rotate> for Command {
        fn from(wire: Rotate) -> Command {
            Command::Rotate {
                degrees: wire.degrees,
            }
        }
    }

    impl From<GaussianBlur> for Command {
        fn from(wire: GaussianBlur) -> Command {
            Command::GaussianBlur {
                radius: wire.radius,
            }
        }
    }

    impl From<DeleteLayer> for Command {
        fn from(wire: DeleteLayer) -> Command {
            Command::DeleteLayer { id: wire.id }
        }
    }

    impl From<DuplicateLayer> for Command {
        fn from(wire: DuplicateLayer) -> Command {
            Command::DuplicateLayer { id: wire.id }
        }
    }

    impl From<RenameLayer> for Command {
        fn from(wire: RenameLayer) -> Command {
            Command::RenameLayer {
                id: wire.id,
                name: wire.name,
            }
        }
    }

    impl From<MoveLayer> for Command {
        fn from(wire: MoveLayer) -> Command {
            Command::MoveLayer {
                id: wire.id,
                index: wire.index,
            }
        }
    }

    impl From<SetLayerVisibility> for Command {
        fn from(wire: SetLayerVisibility) -> Command {
            Command::SetLayerVisibility {
                id: wire.id,
                visible: wire.visible,
            }
        }
    }

    impl From<SetLayerOpacity> for Command {
        fn from(wire: SetLayerOpacity) -> Command {
            Command::SetLayerOpacity {
                id: wire.id,
                opacity: wire.opacity,
            }
        }
    }

    impl From<InsertRasterLayer> for Command {
        fn from(wire: InsertRasterLayer) -> Command {
            Command::InsertRasterLayer {
                above: wire.above,
                x: wire.x,
                y: wire.y,
                width: wire.width,
                height: wire.height,
                pixels: wire.pixels,
                name: wire.name,
                opacity: wire.opacity,
            }
        }
    }

    impl From<SelectRectangle> for Command {
        fn from(wire: SelectRectangle) -> Command {
            Command::SelectRectangle {
                x: wire.x,
                y: wire.y,
                width: wire.width,
                height: wire.height,
                mode: wire.mode,
            }
        }
    }

    impl From<SelectPolygon> for Command {
        fn from(wire: SelectPolygon) -> Command {
            Command::SelectPolygon {
                points: wire.points,
                mode: wire.mode,
            }
        }
    }

    /// Applies the stroke's color rule: a brush requires `color`, and the
    /// eraser does not accept it, including an explicit `null`.
    impl TryFrom<PaintStroke> for Command {
        type Error = EngineError;

        fn try_from(wire: PaintStroke) -> Result<Command, EngineError> {
            let color = match wire.tool {
                StrokeTool::Brush => match wire.color {
                    paint_stroke::Color::Value(color) => Some(color),
                    _ => {
                        return Err(EngineError::InvalidCommand(
                            "a brush stroke requires color".to_string(),
                        ));
                    }
                },
                StrokeTool::Eraser => {
                    if !matches!(wire.color, paint_stroke::Color::Absent) {
                        return Err(EngineError::InvalidCommand(
                            "an eraser stroke does not accept color".to_string(),
                        ));
                    }
                    None
                }
            };
            Ok(Command::PaintStroke {
                id: wire.id,
                tool: wire.tool,
                color,
                size: wire.size,
                opacity: wire.opacity,
                points: wire.points,
            })
        }
    }
}

/// One revision of a session's document.
///
/// Two equal revisions from one session name the same document. They do not
/// name the selection. A selection-only edit keeps the revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Revision(u64);

impl Revision {
    /// The integer stored with this revision.
    pub fn raw(self) -> u64 {
        self.0
    }

    /// A revision from the integer stored for it.
    pub fn from_raw(raw: u64) -> Self {
        Self(raw)
    }
}

/// One stored state of a session, including the selection.
#[derive(Clone, Debug)]
pub struct StateSnapshot {
    pub revision: u64,
    pub document: Document,
    pub selection: Selection,
}

/// A session's pixels, selection, and undo stacks, sharing pixel allocations.
#[derive(Clone, Debug)]
pub struct SessionSnapshot {
    pub history_budget: u64,
    pub next_revision: u64,
    pub current: StateSnapshot,
    pub undo: Vec<StateSnapshot>,
    pub redo: Vec<StateSnapshot>,
}

#[derive(Clone, Debug)]
struct State {
    document: Document,
    revision: Revision,
    selection: Selection,
}

/// Default history budget for [`Session::new`].
pub const DEFAULT_HISTORY_BUDGET: u64 = 512 * 1024 * 1024;

/// A document, its selection, and the undo and redo stacks.
///
/// The history budget limits bytes those stacks hold. Pixel bytes the current
/// document still shares do not count. Mask bytes the current selection still
/// shares do not count. An inactive selection holds no mask bytes.
#[derive(Clone, Debug)]
pub struct Session {
    current: State,
    undo: Vec<State>,
    redo: Vec<State>,
    next_revision: u64,
    history_budget: u64,
}

impl Session {
    /// Starts a session whose selection is inactive and whose undo and redo stacks are empty.
    ///
    /// The history budget is [`DEFAULT_HISTORY_BUDGET`].
    pub fn new(document: Document) -> Self {
        Self::with_history_budget(document, DEFAULT_HISTORY_BUDGET)
    }

    /// Starts a session whose selection is inactive and whose undo and redo stacks are empty.
    ///
    /// A new edit drops the oldest undo states once retained bytes pass
    /// `history_budget`.
    pub fn with_history_budget(document: Document, history_budget: u64) -> Self {
        Self {
            current: State {
                document,
                revision: Revision(0),
                selection: Selection::Inactive,
            },
            undo: Vec::new(),
            redo: Vec::new(),
            next_revision: 1,
            history_budget,
        }
    }

    /// Returns the history budget in bytes.
    pub fn history_budget(&self) -> u64 {
        self.history_budget
    }

    /// Returns the current document.
    pub fn document(&self) -> &Document {
        &self.current.document
    }

    /// Returns the revision of the current document.
    ///
    /// A successful document edit gives a revision this session never returned
    /// before. A selection-only edit keeps the revision. Undo and redo return the
    /// revision stored with the restored document. A failed command keeps the
    /// revision.
    pub fn revision(&self) -> Revision {
        self.current.revision
    }

    pub fn selection(&self) -> &Selection {
        &self.current.selection
    }

    /// Makes `document` current, clears the selection, and clears both stacks.
    ///
    /// The revision is one this session never returned before.
    pub fn replace_document(&mut self, document: Document) {
        self.current = self.fresh(document);
        self.undo.clear();
        self.redo.clear();
    }

    /// Applies `command` to the current document and selection.
    ///
    /// A document edit stores the previous state on the undo stack, clears the
    /// redo stack, and gives the document a revision this session never returned
    /// before. The new state keeps the current selection when the width and
    /// height stay the same. A different width or height stores [`Selection::Inactive`]
    /// on the new state. The previous state's selection stays, so undo restores
    /// that selection with the previous document.
    ///
    /// A selection edit stores the previous state and installs the new selection.
    /// It keeps the current document and the current revision, and it does not
    /// mint a revision. The same selection returns `Ok` and pushes nothing.
    ///
    /// Failure leaves the document, the selection, the revision, and both stacks
    /// unchanged.
    ///
    /// Success then drops the oldest undo states until the rest fit the history
    /// budget. Retained bytes are document pixel bytes not shared with the
    /// current document, plus mask bytes not shared with the current selection.
    /// An inactive selection is 0 mask bytes. A shared buffer counts once. A byte
    /// total that overflows `u64` does not fit. The edit stays applied when the
    /// newest undo state is dropped.
    ///
    /// Rotate accepts a finite multiple of 90 degrees, including negatives and 360.
    /// Positive degrees turn clockwise. Any other number, including NaN, returns
    /// [`EngineError::InvalidDegrees`].
    ///
    /// A layer edit checks its arguments, then commits only when the document
    /// changes. `add_layer`, `duplicate_layer`, and `insert_raster_layer` always
    /// change it. The new id from a duplicate or an inserted raster is the id
    /// that [`Document::layer_ids`] gains. `insert_raster_layer` copies source
    /// pixels that land on the canvas and sets that layer's opacity in the same
    /// commit. Omitted opacity is fully opaque. The canvas size stays the same,
    /// so the selection stays. The same visibility, opacity, name, or index returns
    /// `Ok` and keeps the revision.
    /// [`Opacity::new`] and a move index that does not fit `usize` fail before commit.
    ///
    /// `paint_stroke` targets one layer. A brush needs a color. The active
    /// selection gates the stroke, including a mask of all zeros. An inactive
    /// selection does not. A stroke that changes no pixel returns `Ok` and keeps
    /// the revision. Invalid size, opacity, or points fail before commit.
    ///
    /// `select_rectangle` and `select_polygon` combine a new mask with the
    /// current selection. `select_all` installs a mask of all 255. `deselect`
    /// installs [`Selection::Inactive`]. `invert_selection` inverts an active
    /// mask. Inverting or deselecting an inactive selection, and selecting all
    /// when the mask is already full, return `Ok` and push nothing.
    ///
    /// Undo and redo exchange the current state with the previous or next one,
    /// including the selection and the revision.
    /// An empty stack returns [`EngineError::EmptyHistory`].
    /// Undo and redo do not drop states to meet the budget.
    ///
    /// Layer ids are not reused after undo. The session keeps the higher
    /// `next_layer_id` from the documents it swaps. [`Session::replace_document`]
    /// starts from the new document's own mark.
    pub fn execute(&mut self, command: Command) -> Result<(), EngineError> {
        let next = match command {
            Command::Resize { width, height } => resize(self.document(), width, height)?,
            Command::Rotate { degrees } => {
                rotate_clockwise(self.document(), quarter_turns(degrees)?)
            }
            Command::GaussianBlur { radius } => gaussian_blur(self.document(), radius)?,
            Command::Undo => return self.undo(),
            Command::Redo => return self.redo(),
            Command::SelectRectangle {
                x,
                y,
                width,
                height,
                mode,
            } => {
                let mask = rectangle(
                    self.document().width(),
                    self.document().height(),
                    x,
                    y,
                    width,
                    height,
                )?;
                let selection = combine(self.selection(), mode, &mask);
                self.commit_selection(selection);
                return Ok(());
            }
            Command::SelectPolygon { points, mode } => {
                let mask = polygon(self.document().width(), self.document().height(), &points)?;
                let selection = combine(self.selection(), mode, &mask);
                self.commit_selection(selection);
                return Ok(());
            }
            Command::SelectAll => {
                let mask = full_mask(self.document().width(), self.document().height());
                self.commit_selection(Selection::Active(mask));
                return Ok(());
            }
            Command::Deselect => {
                self.commit_selection(Selection::Inactive);
                return Ok(());
            }
            Command::InvertSelection => {
                let inverted = match self.selection() {
                    Selection::Inactive => return Ok(()),
                    Selection::Active(mask) => invert(mask),
                };
                self.commit_selection(Selection::Active(inverted));
                return Ok(());
            }
            Command::AddLayer => {
                let mut next = self.document().clone();
                next.add_layer();
                next
            }
            Command::DeleteLayer { id } => {
                let mut next = self.document().clone();
                next.delete_layer(id)?;
                next
            }
            Command::DuplicateLayer { id } => {
                let mut next = self.document().clone();
                next.duplicate_layer(id)?;
                next
            }
            Command::RenameLayer { id, name } => {
                if self.document().layer_name(id)? == name {
                    return Ok(());
                }
                let mut next = self.document().clone();
                next.rename_layer(id, &name)?;
                next
            }
            Command::MoveLayer { id, index } => {
                let index = usize::try_from(index).map_err(|_| DocumentError::LayerIndex)?;
                let current = self
                    .document()
                    .layer_ids()
                    .position(|layer| layer == id)
                    .ok_or(DocumentError::MissingLayer)?;
                if index >= self.document().layer_ids().count() {
                    return Err(DocumentError::LayerIndex.into());
                }
                if current == index {
                    return Ok(());
                }
                let mut next = self.document().clone();
                next.move_layer(id, index)?;
                next
            }
            Command::SetLayerVisibility { id, visible } => {
                if self.document().is_visible(id)? == visible {
                    return Ok(());
                }
                let mut next = self.document().clone();
                next.set_visible(id, visible)?;
                next
            }
            Command::SetLayerOpacity { id, opacity } => {
                let opacity = Opacity::new(opacity)?;
                if self.document().opacity(id)? == opacity {
                    return Ok(());
                }
                let mut next = self.document().clone();
                next.set_opacity(id, opacity)?;
                next
            }
            Command::InsertRasterLayer {
                above,
                x,
                y,
                width,
                height,
                pixels,
                name,
                opacity,
            } => {
                let opacity = Opacity::new(opacity)?;
                let pixels: Vec<Rgba> = pixels
                    .into_iter()
                    .map(|[r, g, b, a]| Rgba { r, g, b, a })
                    .collect();
                let mut next = self.document().clone();
                let id = next.insert_raster_layer(above, x, y, width, height, &pixels, &name)?;
                if opacity != Opacity::OPAQUE {
                    next.set_opacity(id, opacity)?;
                }
                next
            }
            Command::PaintStroke {
                id,
                tool,
                color,
                size,
                opacity,
                points,
            } => {
                let color = match tool {
                    StrokeTool::Brush => color.ok_or(PaintError::MissingColor)?,
                    StrokeTool::Eraser => [0, 0, 0],
                };
                let stroke = Stroke {
                    layer: id,
                    tool,
                    color,
                    diameter: size,
                    opacity,
                    points,
                };
                let painted = {
                    let coverage = match &self.current.selection {
                        Selection::Inactive => None,
                        Selection::Active(mask) => Some(mask),
                    };
                    paint_stroke(self.document(), &stroke, coverage)?
                };
                match painted {
                    Some(document) => document,
                    None => return Ok(()),
                }
            }
        };
        self.commit(next);
        Ok(())
    }

    fn fresh(&mut self, document: Document) -> State {
        let revision = Revision(self.next_revision);
        self.next_revision += 1;
        State {
            document,
            revision,
            selection: Selection::Inactive,
        }
    }

    fn commit(&mut self, next: Document) {
        let selection = if next.width() == self.current.document.width()
            && next.height() == self.current.document.height()
        {
            self.current.selection.clone()
        } else {
            Selection::Inactive
        };
        let revision = Revision(self.next_revision);
        self.next_revision += 1;
        self.push_state(State {
            document: next,
            revision,
            selection,
        });
    }

    fn commit_selection(&mut self, selection: Selection) {
        if selection == self.current.selection {
            return;
        }
        let next = State {
            document: self.current.document.clone(),
            revision: self.current.revision,
            selection,
        };
        self.push_state(next);
    }

    /// Changes the history budget and drops the oldest stored states that no longer fit.
    ///
    /// Undo states go first. Redo states go when undo is already within the budget
    /// and the redo stack still exceeds it.
    pub fn set_history_budget(&mut self, history_budget: u64) {
        self.history_budget = history_budget;
        self.trim_history();
    }

    fn push_state(&mut self, next: State) {
        let mut previous = replace(&mut self.current, next);
        share_high_water(&mut self.current.document, &mut previous.document);
        self.undo.push(previous);
        self.redo.clear();
        self.trim_history();
    }

    fn trim_history(&mut self) {
        while !self.undo.is_empty() && !self.retained_fits_budget() {
            self.undo.remove(0);
        }
        while !self.redo.is_empty() && !self.retained_fits_budget() {
            self.redo.remove(0);
        }
    }

    fn retained_fits_budget(&self) -> bool {
        let documents: Vec<_> = self
            .undo
            .iter()
            .chain(self.redo.iter())
            .map(|state| &state.document)
            .collect();
        let selections: Vec<_> = self
            .undo
            .iter()
            .chain(self.redo.iter())
            .map(|state| &state.selection)
            .collect();
        let Some(pixels) = retained_pixel_bytes(&self.current.document, &documents) else {
            return false;
        };
        let Some(masks) = retained_mask_bytes(&self.current.selection, &selections) else {
            return false;
        };
        pixels
            .checked_add(masks)
            .is_some_and(|bytes| bytes <= self.history_budget)
    }

    /// Copies the session. Pixel buffers and masks stay shared.
    pub fn capture(&self) -> SessionSnapshot {
        SessionSnapshot {
            history_budget: self.history_budget,
            next_revision: self.next_revision,
            current: snapshot_state(&self.current),
            undo: self.undo.iter().map(snapshot_state).collect(),
            redo: self.redo.iter().map(snapshot_state).collect(),
        }
    }

    /// Rebuilds a session from [`Session::capture`].
    ///
    /// `next_revision` stays above every stored revision. Undo and redo are kept
    /// as captured, including a redo that sits above the history budget until
    /// the next edit.
    pub fn restore(snapshot: SessionSnapshot) -> Self {
        let mut next_revision = snapshot.next_revision;
        for state in snapshot
            .undo
            .iter()
            .chain(snapshot.redo.iter())
            .chain(std::iter::once(&snapshot.current))
        {
            next_revision = next_revision.max(state.revision.saturating_add(1));
        }
        Self {
            current: state_from(snapshot.current),
            undo: snapshot.undo.into_iter().map(state_from).collect(),
            redo: snapshot.redo.into_iter().map(state_from).collect(),
            next_revision,
            history_budget: snapshot.history_budget,
        }
    }

    fn undo(&mut self) -> Result<(), EngineError> {
        let Some(mut previous) = self.undo.pop() else {
            return Err(EngineError::EmptyHistory);
        };
        share_high_water(&mut self.current.document, &mut previous.document);
        self.redo.push(replace(&mut self.current, previous));
        Ok(())
    }

    fn redo(&mut self) -> Result<(), EngineError> {
        let Some(mut next) = self.redo.pop() else {
            return Err(EngineError::EmptyHistory);
        };
        share_high_water(&mut self.current.document, &mut next.document);
        self.undo.push(replace(&mut self.current, next));
        Ok(())
    }
}

fn snapshot_state(state: &State) -> StateSnapshot {
    StateSnapshot {
        revision: state.revision.0,
        document: state.document.clone(),
        selection: state.selection.clone(),
    }
}

fn state_from(state: StateSnapshot) -> State {
    State {
        document: state.document,
        revision: Revision(state.revision),
        selection: state.selection,
    }
}

fn share_high_water(left: &mut Document, right: &mut Document) {
    let high = left.next_layer_id().max(right.next_layer_id());
    left.raise_next_layer_id(high);
    right.raise_next_layer_id(high);
}

fn quarter_turns(degrees: f32) -> Result<u32, EngineError> {
    // Every integer in this range is exact in f32. NaN and infinities fall outside it.
    const MAX_EXACT_QUARTERS: f32 = 16_777_216.0;
    let quarters = degrees / 90.0;
    let in_range = (-MAX_EXACT_QUARTERS..=MAX_EXACT_QUARTERS).contains(&quarters);
    let whole_number = quarters.fract().abs() <= 0.0;
    if !in_range || !whole_number {
        return Err(EngineError::InvalidDegrees);
    }
    Ok((quarters as i32).rem_euclid(4) as u32)
}
