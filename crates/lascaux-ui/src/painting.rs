use lascaux_engine::{
    Command, CoverageMask, Document, LayerId, PreviewPatch, Stroke, StrokePreview, StrokeStyle,
    StrokeTool,
};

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
    preview: Option<StrokePreview>,
}

impl Painting {
    pub fn new() -> Self {
        Self {
            draft: None,
            preview: None,
        }
    }

    pub fn is_drawing(&self) -> bool {
        self.draft.is_some()
    }

    pub fn cancel(&mut self) {
        self.draft = None;
        self.preview = None;
    }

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
        self.preview = None;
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

    pub fn sync(&mut self, document: &Document, coverage: Option<&CoverageMask>) {
        let Some(draft) = self.draft.as_ref() else {
            return;
        };
        let layer = draft.layer;
        let tool = draft.tool;
        let color = draft.color;
        let size = draft.size;
        let opacity = draft.opacity;
        let point_len = draft.points.len();
        let same = self.preview.as_ref().is_some_and(|preview| {
            preview.matches(
                document,
                StrokeStyle {
                    layer,
                    tool,
                    color,
                    diameter: size,
                    opacity,
                },
                coverage,
            )
        });
        if same {
            let applied = self.preview.as_ref().unwrap().applied();
            if applied == point_len {
                return;
            }
            if applied < point_len {
                let suffix = self.draft.as_ref().unwrap().points[applied..].to_vec();
                if self
                    .preview
                    .as_mut()
                    .unwrap()
                    .append(&suffix, coverage)
                    .is_err()
                {
                    self.preview = None;
                }
                return;
            }
        }
        let stroke = stroke_from_draft(self.draft.as_ref().unwrap());
        self.preview = StrokePreview::start(document, &stroke, coverage)
            .ok()
            .flatten();
    }

    pub fn preview_document(&self) -> Option<&Document> {
        self.preview.as_ref().map(StrokePreview::document)
    }

    pub fn take_patch(&mut self) -> Option<PreviewPatch> {
        self.preview.as_mut().and_then(StrokePreview::take_patch)
    }
}

fn stroke_tool(tool: Tool) -> Option<StrokeTool> {
    match tool {
        Tool::Brush => Some(StrokeTool::Brush),
        Tool::Eraser => Some(StrokeTool::Eraser),
        Tool::Hand | Tool::Zoom | Tool::Marquee | Tool::Lasso => None,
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
