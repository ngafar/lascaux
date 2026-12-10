//! Commands, sessions, and history.

use std::mem::replace;

use lascaux_core::{gaussian_blur, resize, rotate_clockwise};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use lascaux_core::{Document, DocumentError, PngError, Rgba, document_from_png, png_bytes};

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
}

/// One edit, or a request to undo or redo.
///
/// JSON is one object with a `type` field of `resize`, `rotate`, `gaussian_blur`,
/// `undo`, or `redo`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    Resize { width: u32, height: u32 },
    Rotate { degrees: f32 },
    GaussianBlur { radius: f32 },
    Undo,
    Redo,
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

/// A document plus the undo stack and the redo stack.
#[derive(Debug)]
pub struct Session {
    current: State,
    undo: Vec<State>,
    redo: Vec<State>,
    next_revision: u64,
}

impl Session {
    /// Starts a session whose undo and redo stacks are empty.
    pub fn new(document: Document) -> Self {
        Self {
            current: State {
                document,
                revision: Revision(0),
            },
            undo: Vec::new(),
            redo: Vec::new(),
            next_revision: 1,
        }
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
    /// Resize, rotate, and blur call `lascaux_core`. Success stores the previous
    /// document on the undo stack and clears the redo stack. Failure leaves the
    /// document and both stacks unchanged.
    ///
    /// Rotate accepts a finite multiple of 90 degrees, including negatives and 360.
    /// Positive degrees turn clockwise. Any other number, including NaN, returns
    /// [`EngineError::InvalidDegrees`].
    ///
    /// Undo and redo exchange the current document with the previous or next one.
    /// An empty stack returns [`EngineError::EmptyHistory`].
    pub fn execute(&mut self, command: Command) -> Result<(), EngineError> {
        let document = self.document();
        let next = match command {
            Command::Resize { width, height } => resize(document, width, height)?,
            Command::Rotate { degrees } => rotate_clockwise(document, quarter_turns(degrees)?),
            Command::GaussianBlur { radius } => gaussian_blur(document, radius)?,
            Command::Undo => return self.undo(),
            Command::Redo => return self.redo(),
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
        self.undo.push(replace(&mut self.current, next));
        self.redo.clear();
    }

    fn undo(&mut self) -> Result<(), EngineError> {
        let Some(previous) = self.undo.pop() else {
            return Err(EngineError::EmptyHistory);
        };
        self.redo.push(replace(&mut self.current, previous));
        Ok(())
    }

    fn redo(&mut self) -> Result<(), EngineError> {
        let Some(next) = self.redo.pop() else {
            return Err(EngineError::EmptyHistory);
        };
        self.undo.push(replace(&mut self.current, next));
        Ok(())
    }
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
