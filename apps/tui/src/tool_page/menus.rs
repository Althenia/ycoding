use super::{Act, Block, item};
use crate::palette::Command;
use crate::session::App;

pub(super) fn attach() -> Vec<Block> {
    vec![
        item("Attach a file", "", Act::Mention),
        item("Artifacts", "", Act::Run(Command::Files)),
        item("Projects", "", Act::Run(Command::Projects)),
        Block::Soft("Rollout scenarios · not reported".into()),
        Block::Soft("3D example · not reported".into()),
    ]
}

pub(super) fn more() -> Vec<Block> {
    [
        ("Sessions", Act::Run(Command::Sessions)),
        ("Projects", Act::Run(Command::Projects)),
        ("Activity", Act::Run(Command::UnitTimeline)),
        ("Running", Act::Run(Command::Running)),
        ("Review", Act::Run(Command::Diff)),
        ("Changes", Act::Run(Command::Changes)),
        ("Context", Act::Run(Command::Context)),
        ("Usage", Act::Run(Command::Usage)),
        ("Settings", Act::Run(Command::Settings)),
        ("Artifacts", Act::Run(Command::Files)),
    ]
    .into_iter()
    .map(|(title, act)| item(title, "", act))
    .collect()
}

pub(super) fn voice(app: &App) -> Vec<Block> {
    let capabilities = &app.capabilities;
    let mut blocks = Vec::new();
    if capabilities.voice_ready() {
        blocks.push(Block::Soft(app.voice.route_summary(capabilities)));
        blocks.push(item(
            "Start voice conversation",
            "",
            Act::Run(Command::Voice),
        ));
        blocks.push(item("Start a meeting", "", Act::Run(Command::Meetings)));
        blocks.push(Block::Gap);
    } else if capabilities.loaded {
        blocks.push(Block::Soft(capabilities.voice_issue()));
    } else {
        blocks.push(Block::Soft("Voice setup not reported".into()));
    }
    blocks.push(item("Voice & audio", "", Act::Run(Command::Settings)));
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
        blocks.push(item(
            "Voice & audio",
            "",
            Act::Run(Command::MeetingDefaults),
        ));
    } else {
        blocks.push(Block::Soft("Meeting setup not reported".into()));
    }
    if app.id.is_some() {
        blocks.push(item("Live Control", "", Act::Run(Command::Interaction)));
    }
    if capabilities.meeting_ready() || !capabilities.loaded {
        blocks.push(item(
            "Voice & audio",
            "",
            Act::Run(Command::MeetingDefaults),
        ));
    }
    blocks
}
