use super::{
    App, Command, Content, Detail, Do, Editor, Field, Key, Next, Row, preferences::key, title,
};
use crate::atelier::Intent;
use crate::{
    chrome::{ACTIVE, ERROR, INFO, LABEL, NOTE, SUBDUED, SUCCESS, TEXT, TOOL, WARNING},
    style::Color,
    terminal,
};

pub(super) const SETS: [&str; 8] = [
    "buttons",
    "inputs",
    "recovery",
    "overlays",
    "composers",
    "motion",
    "blocks",
    "charts",
];

const LABELS: [&[&str]; 8] = [
    &[
        "Primary action",
        "Secondary action",
        "Destructive action",
        "Success",
        "Waiting",
        "Disabled",
        "Error",
    ],
    &[
        "Text field",
        "Search",
        "Single selection",
        "Multi-select",
        "Switch",
        "Dropdown",
        "Validation",
    ],
    &[
        "Initial load",
        "Empty",
        "Pending",
        "Stale",
        "Interrupted",
        "Offline",
        "Restored",
    ],
    &[
        "Command search",
        "Decision",
        "Confirm",
        "Form",
        "Context",
        "Image",
    ],
    &[
        "Idle",
        "Editing",
        "With file",
        "Queue",
        "Running",
        "Failure",
        "Draft saved",
    ],
    &[
        "Title",
        "Secondary",
        "Active",
        "Complete",
        "Metadata",
        "Reduced motion",
    ],
    &[
        "User",
        "Reply",
        "Tool group",
        "Change",
        "Citation",
        "Agent",
        "Failure",
    ],
    &[
        "Budget",
        "Waveform",
        "Event line",
        "Work tree",
        "Offline",
        "Time range",
    ],
];

#[derive(Default)]
pub(super) struct Sample {
    pub(super) overlay: Option<String>,
    pub(super) text: Editor,
    pub(super) search: Editor,
    selected: usize,
    values: u8,
    changed: bool,
    expanded: bool,
    submitted: bool,
    direction: bool,
}

pub(super) fn set(id: &str) -> Option<usize> {
    SETS.iter().position(|&s| s == id)
}

pub(super) fn content(detail: &Detail, app: &App) -> Content {
    if let Some(index) = set(detail.id) {
        return Content::new(
            title(detail.id),
            LABELS[index]
                .iter()
                .enumerate()
                .map(|(i, label)| Row::new(*label, "", Do::Specimen(i)))
                .collect::<Vec<_>>(),
        );
    }
    match detail.id {
        "help"=>Content::new("Use arrows and Enter to choose an item.",[
            Row::new("All screens",key(app,"command_list"),Do::Finder).describe(format!("{} Sessions  ·  {} new Session\n{} All screens  ·  {} Commands\n{} quit\nFind a page by name or category. Esc returns to this guide.",app.keymap.display("session_list"),app.keymap.display("session_new"),app.keymap.display("command_list"),app.keymap.display("command_search"),app.keymap.display("app_exit"))),
            Row::link("Chat",key(app,"view_focus"),"focus").describe("Type to compose. Esc keeps an unfinished draft."),
            Row::link("Board",key(app,"view_board"),"board").describe("Compare active, completed and waiting work."),
            Row::link("Timeline",key(app,"view_timeline"),"timeline").describe("Follow the prompts and events in the current Session."),
            Row::link("Meetings",key(app,"view_meetings"),"meet").describe("Review your source before starting or joining a meeting."),
            Row::fact("Next action","Tab").describe("Shift+Tab returns to the previous action. Enter selects the focused item."),
            Row::new("Return","Esc",Do::Back),
            Row::new("Toggle sidebar",key(app,"workspace_index"),Do::Shortcut(Intent::Run(Command::WorkspaceIndex))).describe("In navigation, switch between labels and icons. From Home, return to Chat with the sidebar open."),
            Row::new("Fold or restore landscape",key(app,"landscape_toggle"),Do::Shortcut(Intent::Run(Command::Landscape))).describe("Home and sidebar keep their own settings."),
            Row::new(if app.settings.landscape("motion"){"Pause landscapes"}else{"Resume landscapes"},key(app,"landscape_motion"),Do::Shortcut(Intent::Run(Command::LandscapeMotion))).describe("The same motion setting applies to both landscapes."),
            Row::link("New conversation",key(app,"chat_new"),"home"),
            Row::new("Return to Chat",key(app,"chat_return"),Do::Shortcut(Intent::ReturnChat)),
            if app.id.is_some() { Row::new("Recorded searches",key(app,"chat_history"),Do::Shortcut(Intent::Run(Command::RecordedHistory))) } else { Row::link("Recorded searches","Choose a Session","focus").describe("Open a Session first.") },
            Row::link("Team & shells",key(app,"chat_team"),"team"),
            Row::link("Usage",key(app,"chat_usage"),"usage"),
            Row::new("Terminal graphics",app.settings.graphics_mode(),Do::Shortcut(Intent::ToggleGraphics)).describe("Toggle images or text fallback. Press g in this guide."),
            Row::command("Commands",key(app,"command_search"),Command::Commands),
            Row::link("Keyboard shortcuts","Edit","setshortcuts"),
        ]),
        "docs"=>Content::new("Documentation",[
            Row::link("Quick start","Open","home").describe("Choose a folder and write your first prompt. No work starts until you send it."),
            Row::link("Sessions","Open","sessions").describe("Search, reopen and manage conversations. Archive keeps history recoverable."),
            Row::link("Team controls","Open","team").describe("Inspect the owner and current run before starting or stopping work."),
            Row::link("Meeting setup","Open","source").describe("Choose an audio source and review microphone access before you share."),
            Row::link("Keyboard guide","Open","help").describe("Find your effective shortcuts and edit a binding."),
        ]),
        "components"=>Content::new("Reusable terminal primitives",SETS.iter().enumerate().map(|(i,&id)|Row::link(title(id),format!("{:02}",i+1),id).describe(LABELS[i].join(" · "))).collect::<Vec<_>>()),
        "farewell"=>{
            let mut rows=Vec::new();
            if let Ok(id)=detail.origin.verified(app) {
                rows.push(Row::link("Resume session","Return","focus").describe(format!("ycoding --session {id}")));
            }
            let note=if rows.is_empty(){"No confirmed open Session to resume."}else{"Your session is ready to reopen."};
            rows.push(Row::link("Start fresh","New","home"));
            Content::new(note,rows)
        }
        _=>unreachable!(),
    }
}

pub(super) fn keys(detail: &Detail, key: &Key) -> Option<Next> {
    let i = set(detail.id)?;
    let to = match key {
        Key::Left => (i + SETS.len() - 1) % SETS.len(),
        Key::Right => (i + 1) % SETS.len(),
        _ => return None,
    };
    Some(Next::Open(SETS[to]))
}

impl Detail {
    pub(super) fn specimen(&mut self, index: usize) {
        let Some(set) = set(self.id) else {
            return;
        };
        let sample = &mut self.sample;
        let label = LABELS[set][index];
        match (set, index) {
            (0, 5) => {}
            (0, 0 | 3 | 4 | 6) => sample.submitted = !sample.submitted,
            (1, 0) | (4, 0 | 1 | 3 | 4 | 5 | 6) => self.edit = Some(Field::Specimen),
            (1, 1) => self.edit = Some(Field::Search),
            (1, 2 | 5) => sample.selected = (sample.selected + 1) % 2,
            (1, 3) => sample.values = (sample.values + 1) % 4,
            (1, 4) => sample.changed = !sample.changed,
            (1, 6) => {
                sample.overlay = Some(
                    if sample.text.text().trim().is_empty() {
                        "!  Enter a folder"
                    } else {
                        "✓  A value is present"
                    }
                    .into(),
                )
            }
            (3, _) => {
                sample.overlay=Some(match index {
                    0=>"Command search\n\n/  Find an action\n\nKeyboard guide\nSettings\nDocumentation",
                    1=>"Decision\n\nAllow this edit?\n\nDeny       Allow once       Allow for this Session",
                    2=>"Confirm\n\nDelete permanently?\n\n▌ Cancel       Delete",
                    3=>"Form\n\nSelect test target\n\n◉  Local      ○  Remote",
                    4=>"Context\n\nToken use\n\nConversation       —\nTool output        —\nInstructions       —",
                    _=>"Image\n\n◇  Text fallback\n\nFit     Original     Zoom",
                }.to_owned());
            }
            (4, 2) => sample.changed = !sample.changed,
            (5, 4) | (6, 2) => sample.expanded = !sample.expanded,
            (7, 5) => sample.direction = !sample.direction,
            _ => {
                let (text, _) = example(set, index, sample);
                sample.overlay = Some(format!("{label}\n\n{text}"));
            }
        }
    }
}

pub(super) fn example(set: usize, i: usize, sample: &Sample) -> (String, Color) {
    let editor = || {
        sample
            .text
            .view(52, 1)
            .0
            .into_iter()
            .next()
            .unwrap_or_default()
    };
    let (text, color) = match (set, i) {
        (0, 0 | 3) if sample.submitted => ("✓  Applied", SUCCESS),
        (0, 0) => ("↵  Apply change", ACTIVE),
        (0, 1) => ("Esc  Cancel", SUBDUED),
        (0, 2) => ("×  Delete permanently", ERROR),
        (0, 3) => ("✓  Reply saved", SUCCESS),
        (0, 4) => ("◌  Awaiting your decision", WARNING),
        (0, 5) => ("—  Unavailable offline", LABEL),
        (0, _) => ("!  Update failed    Retry →", ERROR),
        (1, 0) => return (format!("❯  {}▎", editor()), TEXT),
        (1, 1) => {
            let q = sample.search.text().to_lowercase();
            let n = LABELS
                .iter()
                .flat_map(|labels| labels.iter())
                .filter(|s| s.to_lowercase().contains(&q))
                .count();
            return (format!("/  {q}      {n} matches"), INFO);
        }
        (1, 2) if sample.selected == 0 => ("◉  Local     ○  Remote", ACTIVE),
        (1, 2) => ("○  Local     ◉  Remote", ACTIVE),
        (1, 3) => {
            return (
                format!(
                    "[{}]  Tests   [{}]  Fixtures",
                    if sample.values & 1 == 0 { "✓" } else { " " },
                    if sample.values & 2 == 0 { " " } else { "✓" }
                ),
                SUCCESS,
            );
        }
        (1, 4) if sample.changed => ("[━○]  Off", SUBDUED),
        (1, 4) => ("[●━]  On", ACTIVE),
        (1, 5) if sample.selected == 0 => ("Local    ▾", SUBDUED),
        (1, 5) => ("Remote    ▾", SUBDUED),
        (1, _) => ("!  Enter a folder", ERROR),
        (2, 0) => ("░░░░░░   ░░░░░░░░░░░", LABEL),
        (2, 1) => ("◇  No matching files", SUBDUED),
        (2, 2) => ("…  Waiting for a reply", INFO),
        (2, 3) => ("◷  Last update not confirmed", WARNING),
        (2, 4) => ("■  Stopped    Resume →", ERROR),
        (2, 5) => ("Draft kept locally    Retry →", ACTIVE),
        (2, _) => ("✓  Up to date", SUCCESS),
        (3, 0) => ("F2  All screens", ACTIVE),
        (3, 1) => ("◇  Edit request", WARNING),
        (3, 2) => ("×  Review deletion", ERROR),
        (3, 3) => ("↵  Select test target", INFO),
        (3, 4) => ("▥  Token use", TOOL),
        (3, _) => ("◉  Open preview", SUCCESS),
        (4, 0) => ("❯  Message YCoding…", LABEL),
        (4, 1) => return (format!("❯  {}▎", editor()), TEXT),
        (4, 2) if sample.changed => ("+  Attach context", INFO),
        (4, 2) => ("+  Attachment    ×", INFO),
        (4, 3) => ("↑  Queued    Edit", TOOL),
        (4, 4) => ("↳  Send guidance", ACTIVE),
        (4, 5) => ("!  Retry    Keep draft", ERROR),
        (4, _) => ("✓  Restore", SUCCESS),
        (5, 0) => ("Session title", TEXT),
        (5, 1) => ("Updated  ·  This machine", LABEL),
        (5, 2) => ("▌  Selected item", ACTIVE),
        (5, 3) => ("✓  Confirmed result", SUCCESS),
        (5, 4) | (6, 2) if sample.expanded => ("▾  Hide tool calls", INFO),
        (5, 4) => ("▸  Show tool calls", INFO),
        (5, _) => {
            return (
                format!(
                    "{}  Same state, still glyph",
                    crate::message::sending_spinner(0, true)
                ),
                TOOL,
            );
        }
        (6, 0) => ("▰  You", INFO),
        (6, 1) => ("✦  YCoding", ACTIVE),
        (6, 2) => ("✓  Reads   ·   Edits", TOOL),
        (6, 3) => ("+  if current { apply() }", SUCCESS),
        (6, 4) => ("↗  Source · line", TOOL),
        (6, 5) => ("╰  Agent    Running", NOTE),
        (6, _) => ("!  Command failed", ERROR),
        (7, 0) => ("──────────────   No budget data", INFO),
        (7, 1) => return (format!("{}  No signal", crate::voice::wave(&[])), NOTE),
        (7, 2) => ("◆━━━━◆━━━━○┈┈┈○", SUCCESS),
        (7, 3) => ("├─ Agent   ╰─ Shell", TOOL),
        (7, 4) => {
            return (
                format!("{}  No sample", crate::services::sparkline(&[])),
                LABEL,
            );
        }
        (7, _) if sample.direction => ("Earlier  ──────  Latest", SUBDUED),
        (7, _) => ("Start  ──────  End", SUBDUED),
        _ => unreachable!(),
    };
    (terminal::safe(text), color)
}
