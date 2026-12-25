use super::{Act, Block, item};
use crate::palette::Command;
use crate::session::{App, Modal};

pub(super) fn attach() -> Vec<Block> {
    vec![
        item("Attach a file", "", Act::Mention),
        item("Artifacts", "", Act::Run(Command::Files)),
        item("Projects", "", Act::Run(Command::Projects)),
    ]
}

pub(crate) fn current_tool(app: &App) -> Option<Command> {
    Some(match &app.modal {
        Modal::Sessions(_) => Command::Sessions,
        Modal::Projects(_) => Command::Projects,
        Modal::Operations(_) => Command::Running,
        Modal::Changes { .. } => Command::Changes,
        Modal::Context(_) => Command::Context,
        Modal::Usage(_) => Command::Usage,
        Modal::Service(dialog)
            if matches!(
                dialog.as_ref(),
                crate::services::Dialog::Settings { .. } | crate::services::Dialog::Controls(_)
            ) =>
        {
            Command::Settings
        }
        Modal::Files(_) => Command::Files,
        Modal::None if app.history.diff.is_some() => Command::Diff,
        Modal::None if app.sheets.view == crate::sheet::View::Timeline => Command::UnitTimeline,
        _ => return None,
    })
}

pub(super) fn more(app: &App) -> Vec<Block> {
    let current = current_tool(app);
    [
        ("Sessions", Command::Sessions),
        ("Projects", Command::Projects),
        ("Activity", Command::UnitTimeline),
        ("Running", Command::Running),
        ("Review", Command::Diff),
        ("Changes", Command::Changes),
        ("Context", Command::Context),
        ("Usage", Command::Usage),
        ("Settings", Command::Settings),
        ("Artifacts", Command::Files),
    ]
    .into_iter()
    .map(|(title, command)| Block::Item {
        title: title.into(),
        detail: String::new(),
        mark: Some(command) == current,
        act: Act::Run(command),
    })
    .collect()
}

fn voice_settings() -> Block {
    item("Voice & audio", "", Act::VoiceSettings)
}

pub(super) fn voice(app: &App) -> Vec<Block> {
    let capabilities = &app.capabilities;
    let mut blocks = vec![
        Block::Soft(format!("Voice {}", app.voice.selected_voice())),
        Block::Soft(format!(
            "Persona {}",
            app.voice.preferences().persona.label()
        )),
    ];
    if capabilities.voice_ready() {
        blocks.push(Block::Soft(app.voice.route_summary(capabilities)));
        blocks.push(item(
            "Start voice conversation",
            "",
            Act::Run(Command::Voice),
        ));
        blocks.push(Block::Gap);
    } else if capabilities.loaded {
        blocks.push(Block::Soft(capabilities.voice_issue()));
    } else {
        blocks.push(Block::Soft("Voice setup not reported".into()));
    }
    if capabilities.meeting_ready() {
        blocks.push(item("Start a meeting", "", Act::Run(Command::Meetings)));
    }
    blocks.push(voice_settings());
    blocks
}

pub(super) fn meeting(app: &App) -> Vec<Block> {
    let capabilities = &app.capabilities;
    let mut blocks = Vec::new();
    if capabilities.meeting_ready() {
        blocks.push(item("Start a meeting", "", Act::Run(Command::Meetings)));
    } else if capabilities.loaded {
        blocks.push(Block::Soft(
            capabilities
                .meeting_setup_issue
                .clone()
                .unwrap_or_else(|| "No meeting profile is configured".into()),
        ));
        blocks.push(voice_settings());
    } else {
        blocks.push(Block::Soft("Meeting setup not reported".into()));
    }
    if app.id.is_some() {
        blocks.push(item("Live Control", "", Act::Run(Command::Interaction)));
    }
    if capabilities.meeting_ready() || !capabilities.loaded {
        blocks.push(voice_settings());
    }
    blocks
}
