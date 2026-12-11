use super::canvas::Tool;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    NewDocument,
    Open,
    Save,
    SaveAs,
    Redo,
    Undo,
    FitOnScreen,
    ActualSize,
    SelectAll,
    Deselect,
    InvertSelection,
    SelectTool(Tool),
}

struct Binding {
    action: Action,
    shortcut: egui::KeyboardShortcut,
}

// Redo is before Undo. `matches_logically` treats extra Shift as a match.
const COMMANDS: &[Binding] = &[
    Binding {
        action: Action::NewDocument,
        shortcut: egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::N),
    },
    Binding {
        action: Action::Open,
        shortcut: egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::O),
    },
    // Save As is before Save. `matches_logically` treats extra Shift as a match.
    Binding {
        action: Action::SaveAs,
        shortcut: egui::KeyboardShortcut::new(
            egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT),
            egui::Key::S,
        ),
    },
    Binding {
        action: Action::Save,
        shortcut: egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::S),
    },
    Binding {
        action: Action::Redo,
        shortcut: egui::KeyboardShortcut::new(
            egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT),
            egui::Key::Z,
        ),
    },
    Binding {
        action: Action::Undo,
        shortcut: egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Z),
    },
    Binding {
        action: Action::FitOnScreen,
        shortcut: egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Num0),
    },
    Binding {
        action: Action::ActualSize,
        shortcut: egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Num1),
    },
    Binding {
        action: Action::SelectAll,
        shortcut: egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::A),
    },
    Binding {
        action: Action::Deselect,
        shortcut: egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::D),
    },
    Binding {
        action: Action::InvertSelection,
        shortcut: egui::KeyboardShortcut::new(
            egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT),
            egui::Key::I,
        ),
    },
];

pub(crate) fn shortcut(action: Action) -> Option<egui::KeyboardShortcut> {
    COMMANDS
        .iter()
        .find(|binding| binding.action == action)
        .map(|binding| binding.shortcut)
}

pub(crate) fn pressed(ctx: &egui::Context) -> Option<Action> {
    if ctx.text_edit_focused() {
        return None;
    }
    for binding in COMMANDS {
        let shortcut = binding.shortcut;
        if ctx.input_mut(|input| input.consume_shortcut(&shortcut)) {
            return Some(binding.action);
        }
    }
    ctx.input_mut(consume_bare_tool)
}

// `consume_key(Modifiers::NONE, Key::H)` also matches Shift+H and Alt+H.
fn consume_bare_tool(input: &mut egui::InputState) -> Option<Action> {
    let mut action = None;
    input.events.retain(|event| {
        if action.is_some() {
            return true;
        }
        let egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = event
        else {
            return true;
        };
        if !modifiers.is_none() {
            return true;
        }
        action = match key {
            egui::Key::B => Some(Action::SelectTool(Tool::Brush)),
            egui::Key::E => Some(Action::SelectTool(Tool::Eraser)),
            egui::Key::M => Some(Action::SelectTool(Tool::Marquee)),
            egui::Key::L => Some(Action::SelectTool(Tool::Lasso)),
            egui::Key::H => Some(Action::SelectTool(Tool::Hand)),
            egui::Key::Z => Some(Action::SelectTool(Tool::Zoom)),
            _ => None,
        };
        action.is_none()
    });
    action
}
