//! Pointer gesture for one brush or eraser stroke.
//!
//! Samples stay here until the pointer comes up. The document changes only when
//! the window executes the returned command.

use lascaux_engine::{Command, Document, LayerId, Stroke, StrokeTool, paint_stroke};

use crate::canvas::Tool;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BrushSettings {
    pub size: f32,
    pub color: [u8; 3],
    pub opacity: f32,
}

impl Default for BrushSettings {
    fn default() -> Self {
        Self {
            size: 4.0,
            color: [0, 0, 0],
            opacity: 1.0,
        }
    }
}

struct Draft {
    layer: LayerId,
    tool: StrokeTool,
    color: [u8; 3],
    size: f32,
    opacity: f32,
    points: Vec<[f32; 2]>,
}

pub(crate) struct Painting {
    draft: Option<Draft>,
}

impl Painting {
    pub fn new() -> Self {
        Self { draft: None }
    }

    pub fn is_drawing(&self) -> bool {
        self.draft.is_some()
    }

    pub fn cancel(&mut self) {
        self.draft = None;
    }

    /// Diameter of the cursor ring. A stroke already in progress keeps the size it started with.
    pub fn diameter(&self, settings: BrushSettings) -> f32 {
        self.draft
            .as_ref()
            .map(|draft| draft.size)
            .unwrap_or(settings.size)
    }

    pub fn begin(&mut self, layer: LayerId, tool: Tool, settings: BrushSettings, point: [f32; 2]) {
        let Some(tool) = stroke_tool(tool) else {
            return;
        };
        self.draft = Some(Draft {
            layer,
            tool,
            color: settings.color,
            size: settings.size,
            opacity: settings.opacity,
            points: vec![point],
        });
    }

    pub fn extend(&mut self, point: [f32; 2]) {
        let Some(draft) = &mut self.draft else {
            return;
        };
        if draft.points.last() == Some(&point) {
            return;
        }
        draft.points.push(point);
    }

    pub fn end(&mut self) -> Option<Command> {
        self.draft.take().map(command_from_draft)
    }

    pub fn preview(&self, document: &Document) -> Option<Document> {
        let draft = self.draft.as_ref()?;
        paint_stroke(document, &stroke_from_draft(draft))
            .ok()
            .flatten()
    }
}

pub(crate) fn preview_command(document: &Document, command: &Command) -> Option<Document> {
    let Command::PaintStroke {
        id,
        tool,
        color,
        size,
        opacity,
        points,
    } = command
    else {
        return None;
    };
    paint_stroke(
        document,
        &Stroke {
            layer: *id,
            tool: *tool,
            color: color.unwrap_or([0, 0, 0]),
            diameter: *size,
            opacity: *opacity,
            points: points.clone(),
        },
    )
    .ok()
    .flatten()
}

fn stroke_tool(tool: Tool) -> Option<StrokeTool> {
    match tool {
        Tool::Brush => Some(StrokeTool::Brush),
        Tool::Eraser => Some(StrokeTool::Eraser),
        Tool::Hand | Tool::Zoom => None,
    }
}

fn stroke_from_draft(draft: &Draft) -> Stroke {
    Stroke {
        layer: draft.layer,
        tool: draft.tool,
        color: draft.color,
        diameter: draft.size,
        opacity: draft.opacity,
        points: draft.points.clone(),
    }
}

fn command_from_draft(draft: Draft) -> Command {
    Command::PaintStroke {
        id: draft.layer,
        tool: draft.tool,
        color: match draft.tool {
            StrokeTool::Brush => Some(draft.color),
            StrokeTool::Eraser => None,
        },
        size: draft.size,
        opacity: draft.opacity,
        points: draft.points,
    }
}
