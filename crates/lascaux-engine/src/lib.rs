//! Commands, sessions, and history.

use std::mem::replace;

use lascaux_core::{Opacity, gaussian_blur, resize, retained_pixel_bytes, rotate_clockwise};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use lascaux_core::{
    Document, DocumentError, LayerId, PaintError, PngError, ProjectError, Rgba, Stroke, StrokeTool,
    document_from_png, document_from_project, paint_stroke, png_bytes, png_preserves_layers,
    project_bytes,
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
}

/// One edit, or a request to undo or redo.
///
/// JSON is one object with a `type` field of `resize`, `rotate`, `gaussian_blur`,
/// `add_layer`, `delete_layer`, `duplicate_layer`, `rename_layer`, `move_layer`,
/// `set_layer_visibility`, `set_layer_opacity`, `paint_stroke`, `undo`, or `redo`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// One whole stroke. `tool` is `brush` or `eraser`. A brush requires `color`
    /// as `[r, g, b]`. `points` are `[x, y]` document coordinates.
    PaintStroke {
        #[serde(with = "layer_id")]
        id: LayerId,
        #[serde(with = "stroke_tool")]
        tool: StrokeTool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<[u8; 3]>,
        size: f32,
        opacity: f32,
        points: Vec<[f32; 2]>,
    },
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
/// Unknown fields and an unknown `type` return [`EngineError::InvalidCommand`].
pub fn command_from_json(json: &str) -> Result<Command, EngineError> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(invalid_command)?;
    let command = Command::deserialize(&value).map_err(invalid_command)?;
    let Some(fields) = value.as_object() else {
        return Err(EngineError::InvalidCommand(
            "command json must be an object".to_string(),
        ));
    };
    let allowed: &[&str] = match &command {
        Command::Resize { .. } => &["type", "width", "height"],
        Command::Rotate { .. } => &["type", "degrees"],
        Command::GaussianBlur { .. } => &["type", "radius"],
        Command::AddLayer => &["type"],
        Command::DeleteLayer { .. } | Command::DuplicateLayer { .. } => &["type", "id"],
        Command::RenameLayer { .. } => &["type", "id", "name"],
        Command::MoveLayer { .. } => &["type", "id", "index"],
        Command::SetLayerVisibility { .. } => &["type", "id", "visible"],
        Command::SetLayerOpacity { .. } => &["type", "id", "opacity"],
        Command::PaintStroke {
            tool: StrokeTool::Brush,
            ..
        } => &["type", "id", "tool", "color", "size", "opacity", "points"],
        Command::PaintStroke {
            tool: StrokeTool::Eraser,
            ..
        } => &["type", "id", "tool", "size", "opacity", "points"],
        Command::Undo | Command::Redo => &["type"],
    };
    if fields.len() != allowed.len() || allowed.iter().any(|key| !fields.contains_key(*key)) {
        return Err(EngineError::InvalidCommand(
            "command json has unknown or missing fields".to_string(),
        ));
    }
    Ok(command)
}

fn invalid_command(error: serde_json::Error) -> EngineError {
    EngineError::InvalidCommand(error.to_string())
}

/// One state of a session's document.
///
/// Two equal revisions from one session name the same document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Revision(u64);

#[derive(Debug)]
struct State {
    document: Document,
    revision: Revision,
}

/// Default history budget for [`Session::new`].
pub const DEFAULT_HISTORY_BUDGET: u64 = 512 * 1024 * 1024;

/// A document plus the undo stack and the redo stack.
///
/// The history budget limits pixel bytes those stacks hold.
/// Buffers the current document still shares do not count.
#[derive(Debug)]
pub struct Session {
    current: State,
    undo: Vec<State>,
    redo: Vec<State>,
    next_revision: u64,
    history_budget: u64,
}

impl Session {
    /// Starts a session whose undo and redo stacks are empty.
    ///
    /// The history budget is [`DEFAULT_HISTORY_BUDGET`].
    pub fn new(document: Document) -> Self {
        Self::with_history_budget(document, DEFAULT_HISTORY_BUDGET)
    }

    /// Starts a session whose undo and redo stacks are empty.
    ///
    /// A new edit drops the oldest undo states once retained pixel bytes pass
    /// `history_budget`.
    pub fn with_history_budget(document: Document, history_budget: u64) -> Self {
        Self {
            current: State {
                document,
                revision: Revision(0),
            },
            undo: Vec::new(),
            redo: Vec::new(),
            next_revision: 1,
            history_budget,
        }
    }

    /// Returns the history budget in pixel bytes.
    pub fn history_budget(&self) -> u64 {
        self.history_budget
    }

    /// Returns the current document.
    pub fn document(&self) -> &Document {
        &self.current.document
    }

    /// Returns the revision of the current document.
    ///
    /// A successful edit gives a revision this session never returned before.
    /// Undo and redo return the revision the restored document had.
    /// A failed command keeps the revision.
    pub fn revision(&self) -> Revision {
        self.current.revision
    }

    /// Makes `document` current with empty undo and redo stacks and a revision
    /// this session never returned before.
    pub fn replace_document(&mut self, document: Document) {
        self.current = self.fresh(document);
        self.undo.clear();
        self.redo.clear();
    }

    /// Applies `command` to the current document.
    ///
    /// Success stores the previous document on the undo stack and clears the
    /// redo stack. Failure leaves the document and both stacks unchanged.
    ///
    /// Success then drops the oldest undo states until the rest fit the history
    /// budget. A byte total that overflows `u64` does not fit. The edit stays
    /// applied when the newest undo state is dropped.
    ///
    /// Rotate accepts a finite multiple of 90 degrees, including negatives and 360.
    /// Positive degrees turn clockwise. Any other number, including NaN, returns
    /// [`EngineError::InvalidDegrees`].
    ///
    /// A layer edit checks its arguments, then commits only when the document
    /// changes. `add_layer` and `duplicate_layer` always change it. The new id
    /// from a duplicate is the id that [`Document::layer_ids`] gains. The same
    /// visibility, opacity, name, or index returns `Ok` and keeps the revision.
    /// [`Opacity::new`] and a move index that does not fit `usize` fail before commit.
    ///
    /// `paint_stroke` targets one layer. A brush needs a color. A stroke that
    /// changes no pixel returns `Ok` and keeps the revision. Invalid size,
    /// opacity, or points fail before commit.
    ///
    /// Undo and redo exchange the current document with the previous or next one.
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
                match paint_stroke(self.document(), &stroke)? {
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
        State { document, revision }
    }

    fn commit(&mut self, next: Document) {
        let next = self.fresh(next);
        let mut previous = replace(&mut self.current, next);
        share_high_water(&mut self.current.document, &mut previous.document);
        self.undo.push(previous);
        self.redo.clear();
        while !self.undo.is_empty() && !self.retained_fits_budget() {
            self.undo.remove(0);
        }
    }

    fn retained_fits_budget(&self) -> bool {
        let retained: Vec<_> = self
            .undo
            .iter()
            .chain(self.redo.iter())
            .map(|state| &state.document)
            .collect();
        match retained_pixel_bytes(&self.current.document, &retained) {
            Some(bytes) => bytes <= self.history_budget,
            None => false,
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
