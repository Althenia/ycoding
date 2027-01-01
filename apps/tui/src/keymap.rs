use crate::{
    palette::Command,
    session::App,
    terminal::{self, Key, Mods},
};
use serde_json::{Map, Value};

pub(crate) const DIALOG_PROMPT_SUBMIT: &str = "dialog.prompt.submit";
pub(crate) mod meeting {
    pub const ENGINEERING: char = 'e';
    pub const RECAP: char = 'E';
    pub const IMPORT: char = 'i';
    pub const PASSIVE: char = 'p';
    pub const STOP_PASSIVE: char = 'P';
    pub const HELP: char = '?';
    pub const SEARCH: char = '/';
    pub const REFRESH: char = 'g';
    pub const NEXT: char = 'n';
    pub const ANALYZE: char = 'a';
    pub const CANCEL: char = 'x';
    pub const CORRECT: char = 'c';
    pub const FRAME: char = 'f';
    pub const CLIP: char = 'l';
    pub const PLAY_CLIP: char = ' ';
    pub const RENAME: char = 't';
    pub const DELETE: char = 'D';
    pub const CONFIRM: char = 'y';
    pub const REJECT: char = 'r';
    pub const DRAFT: char = 'd';
    pub const IMPLEMENT: char = 'w';
    pub const OPEN: char = 'o';
}
pub(crate) const VOICE_START: char = 's';
pub(crate) const VOICE_MUTE: char = 'm';
pub(crate) const VOICE_INTERRUPT_PLAYBACK: char = 'i';
pub(crate) const VOICE_STOP: char = 'x';
pub(crate) const INTERACTION_STOP: char = 'x';
pub(crate) const INTERACTION_RESUME: char = 'r';
pub(crate) const INTERACTION_PAUSE: char = 'p';
pub(crate) const INTERACTION_STOP_ACTION: char = 'a';
pub(crate) const INTERACTION_CORRECT: char = 'c';

const DEFAULTS: &[(&str, &str)] = &[
    ("command_list", "f2,ctrl+p"),
    ("command_search", "<leader>/"),
    ("workspace_index", "b,shift+b"),
    ("landscape_toggle", "l,shift+l"),
    ("landscape_motion", "m,shift+m"),
    ("chat_return", "c,shift+c"),
    ("chat_new", "n,shift+n"),
    ("chat_usage", "u,shift+u"),
    ("chat_history", "h,shift+h"),
    ("chat_team", "t,shift+t"),
    ("chat_running", "r,shift+r"),
    ("chat_audio", "comma"),
    ("chat_input", "shift+i"),
    ("team_search", "/"),
    ("team_active", "left"),
    ("team_finished", "right"),
    ("team_next", "tab"),
    ("team_previous", "shift+tab"),
    ("chat_prompt_next", "down"),
    ("chat_prompt_previous", "up"),
    ("help_show", "f1,<leader>?"),
    ("sidebar_toggle", "<leader>b"),
    ("sidebar_tab", "f9"),
    ("board_column", "shift+f3"),
    ("board_classic", "shift+f4"),
    ("panel_sessions", "shift+f6"),
    ("panel_evidence", "f7"),
    ("panel_menu", "f8"),
    ("more_tools", "f10"),
    ("session_new", "<leader>n"),
    ("session_list", "<leader>l"),
    ("dot_thread_list", "<leader>k"),
    ("session_fork", "none"),
    ("session_rename", "ctrl+r"),
    ("session_share", "none"),
    ("session_skill_conflict_resolve", "<leader>i"),
    ("session_interrupt", "escape"),
    ("session_compact", "<leader>c"),
    ("session_queued_prompts", "<leader>Q"),
    ("session_child_first", "down,<leader>down"),
    ("session_task_pin_toggle", "p"),
    (crate::composer::ANSWER, "r"),
    ("swarm_board", "<leader>w"),
    ("interaction_stop", "<leader>h"),
    ("interaction_resume", "<leader>y"),
    ("interaction_panel", "none"),
    ("project_members", "<leader>p"),
    ("app_exit", "ctrl+c,ctrl+d,<leader>q"),
    ("input_clear", "ctrl+c"),
    ("input_paste", "ctrl+v,super+v"),
    ("prompt.autocomplete.prev", "up,ctrl+p"),
    ("prompt.autocomplete.next", "down,ctrl+n"),
    ("prompt.autocomplete.hide", "escape"),
    ("prompt.autocomplete.select", "return"),
    ("prompt.autocomplete.complete", "tab"),
    ("prompt_submit", "none"),
    ("input_submit", "return"),
    ("input_undo", "ctrl+-,super+z"),
    ("input_redo", "ctrl+.,super+shift+z"),
    (
        "input_newline",
        "shift+return,ctrl+return,alt+return,ctrl+j",
    ),
    ("input_visual_line_home", "alt+a"),
    ("input_visual_line_end", "alt+e"),
    ("input_buffer_home", "home"),
    ("input_buffer_end", "end"),
    ("input_delete_line", "ctrl+shift+d"),
    ("input_word_forward", "alt+f,alt+right,ctrl+right"),
    ("input_word_backward", "alt+b,alt+left,ctrl+left"),
    ("input_delete_word_forward", "alt+d,alt+delete,ctrl+delete"),
    ("history_previous", "up"),
    ("history_next", "down"),
    ("input_move_up", "up"),
    ("input_move_down", "down"),
    ("input_backspace", "backspace,shift+backspace"),
    ("input_delete", "ctrl+d,delete,shift+delete"),
    ("dialog.mcp.toggle", "space"),
    ("input_attachment_preview", "alt+v"),
    ("dialog.attachment.preview", "space"),
    ("dialog.image.zoom_in", "="),
    ("dialog.image.zoom_out", "-"),
    ("dialog.image.fit", "0"),
    ("dialog.image.original", "1"),
    ("dialog.image.next", "tab"),
    ("dialog.image.previous", "shift+tab"),
    ("dialog.image.remove", "delete"),
    ("dialog.image.save", "s"),
    ("dialog.image.attach", "a"),
    ("dialog.image.retry", "r"),
    ("dialog.video.open", "o"),
    ("dialog.video.save", "s"),
    ("dialog.video.attach", "a"),
    ("dialog.video.edit", "e"),
    ("dialog.video.extend", "x"),
    ("dialog.video.save_as", "p"),
    ("dialog.video.cancel", "c"),
    ("dialog.video.retry", "r"),
    ("dialog.video.resume", "u"),
    ("messages_explore", "<leader>j"),
    ("dialog.answer.baseline", "b"),
    ("dialog.answer.clear", "c"),
    ("dialog.answer.save", "s"),
    ("dialog.answer.undo", "u"),
    ("dialog.answer.reset", "r"),
    ("dialog.answer.isolate", "i"),
    ("dialog.answer.hide", "h"),
    ("dialog.answer.show_all", "a"),
    ("dialog.answer.table", "t"),
    ("dialog.answer.companion", "o"),
    ("dialog.autonomous.mode_previous", "left"),
    ("dialog.autonomous.mode_next", "right"),
    ("dialog.autonomous.all_manual", "1"),
    ("dialog.autonomous.all_auto", "2"),
    ("dialog.autonomous.default_save", "s"),
    ("dialog.autonomous.default_reset", "r"),
    ("shell_output_back", "escape"),
    ("shell_output_kill", "ctrl+d"),
    ("input_select_left", "shift+left"),
    ("input_select_right", "shift+right"),
    ("input_select_up", "shift+up"),
    ("input_select_down", "shift+down"),
    ("input_select_visual_line_home", "alt+shift+a"),
    ("input_select_visual_line_end", "alt+shift+e"),
    ("input_select_all", "super+a"),
    ("input_select_word_forward", "alt+shift+f,alt+shift+right"),
    ("input_select_word_backward", "alt+shift+b,alt+shift+left"),
    ("input_select_line_home", "ctrl+shift+a"),
    ("input_select_line_end", "ctrl+shift+e"),
    ("input_select_buffer_home", "shift+home"),
    ("input_select_buffer_end", "shift+end"),
    ("input_move_left", "left,ctrl+b"),
    ("input_move_right", "right,ctrl+f"),
    ("input_line_home", "ctrl+a"),
    ("input_line_end", "ctrl+e"),
    ("input_delete_to_line_start", "ctrl+u"),
    ("input_delete_to_line_end", "ctrl+k"),
    (
        "input_delete_word_backward",
        "ctrl+w,ctrl+backspace,alt+backspace",
    ),
    ("model_list", "<leader>m"),
    ("model_provider_list", "ctrl+a"),
    ("model_favorite_toggle", "ctrl+f"),
    ("model_cycle_recent", "f11"),
    ("model_cycle_recent_reverse", "shift+f2"),
    ("model_cycle_favorite", "none"),
    ("model_cycle_favorite_reverse", "none"),
    ("mcp_list", "none"),
    ("agent_list", "<leader>a"),
    ("agent_cycle", "tab"),
    ("agent_cycle_reverse", "none"),
    ("variant_cycle", "ctrl+t"),
    ("messages_page_up", "pageup,ctrl+alt+b"),
    ("messages_page_down", "pagedown,ctrl+alt+f"),
    ("messages_undo", "<leader>u"),
    ("messages_redo", "<leader>r"),
    ("prompt_steer", "<leader>d"),
    ("scrollbar_toggle", "none"),
    ("session_background", "ctrl+b"),
    ("session_child_cycle", "right"),
    ("session_child_cycle_reverse", "left"),
    ("session_parent", "up"),
    ("session_quick_switch_1", "<leader>alt+1"),
    ("session_quick_switch_2", "<leader>alt+2"),
    ("session_quick_switch_3", "<leader>alt+3"),
    ("session_quick_switch_4", "<leader>alt+4"),
    ("session_quick_switch_5", "<leader>alt+5"),
    ("session_quick_switch_6", "<leader>alt+6"),
    ("session_quick_switch_7", "<leader>alt+7"),
    ("session_quick_switch_8", "<leader>alt+8"),
    ("session_quick_switch_9", "<leader>alt+9"),
    ("stash_delete", "ctrl+d"),
    ("messages_first", "ctrl+g,home,alt+home"),
    ("messages_last", "ctrl+alt+g,end"),
    ("messages_last_user", "alt+end"),
    ("messages_return", "<leader>."),
    ("prompt_stash", "none"),
    ("prompt_stash_pop", "none"),
    ("prompt_stash_list", "none"),
    ("session_find", "ctrl+shift+g"),
    ("messages_copy", "<leader>o"),
    ("messages_menu", "shift+f10,menu"),
    ("messages_line_up", "ctrl+alt+y"),
    ("messages_line_down", "ctrl+alt+e"),
    ("messages_half_page_up", "ctrl+alt+u"),
    ("messages_half_page_down", "ctrl+alt+d"),
    ("messages_next", "alt+down"),
    ("messages_previous", "alt+up"),
    ("messages_next_user", "alt+shift+down"),
    ("messages_previous_user", "alt+shift+up"),
    ("theme_switch_mode", "none"),
    ("theme_mode_lock", "none"),
    ("terminal_suspend", "ctrl+z"),
    ("terminal_title_toggle", "none"),
    ("app_toggle_animations", "none"),
    ("app_toggle_file_context", "none"),
    ("app_toggle_diffwrap", "none"),
    ("app_toggle_paste_summary", "none"),
    ("dialog.select.prev", "up,ctrl+p"),
    ("dialog.select.next", "down,ctrl+n"),
    ("dialog.select.page_up", "pageup"),
    ("dialog.select.page_down", "pagedown"),
    ("dialog.select.home", "home"),
    ("dialog.select.end", "end"),
    ("dialog.select.submit", "return"),
    (DIALOG_PROMPT_SUBMIT, "return"),
    ("projects.home", "tab"),
    ("workspaces.back", "escape"),
    ("workspaces.open", "return"),
    ("workspaces.delete", "ctrl+d"),
    ("workspaces.forget", "ctrl+x"),
    ("workspaces.refresh", "ctrl+r"),
    ("workspaces.add_folder", "ctrl+n"),
    ("docs_open", "none"),
    ("diff_open", "none"),
    ("editor_open", "<leader>e"),
    ("prompt_editor_context_clear", "none"),
    ("prompt.prediction.accept", "right"),
    ("theme_list", "<leader>t"),
    ("status_view", "<leader>s"),
    ("debug_view", "none"),
    ("session_export", "<leader>x"),
    ("session_copy", "none"),
    ("session_move", "none"),
    ("dialog.move_session.refresh", "ctrl+r"),
    ("dialog.move_session.new", "ctrl+m"),
    ("dialog.move_session.delete", "ctrl+d"),
    ("dialog.project_copy.generate", "tab"),
    ("session_timeline", "<leader>g"),
    ("provider_connect", "none"),
    ("variant_list", "<leader>v"),
    ("display_thinking", "none"),
    ("prompt_skills", "none"),
    ("session_delete", "ctrl+d"),
    ("session_archive", "ctrl+a"),
    ("session_pin_toggle", "ctrl+f"),
    ("diff_close", "escape,q"),
    ("diff_toggle", "enter,space"),
    ("diff_expand", "right"),
    ("diff_expand_all", "E"),
    ("diff_collapse", "left"),
    ("diff_switch_focus", "tab"),
    ("diff_next_hunk", "]"),
    ("diff_previous_hunk", "["),
    ("diff_next_file", "n"),
    ("diff_previous_file", "p"),
    ("diff_toggle_file_tree", "b"),
    ("diff_single_patch", "s"),
    ("diff_switch_source", "d"),
    ("diff_toggle_view", "v"),
    ("diff_help", "?"),
    ("view_board", "f4,1,<leader>1,alt+1"),
    ("view_focus", "f3,2,<leader>2,alt+2"),
    ("view_timeline", "f5,3,<leader>3,alt+3"),
    ("view_meetings", "f6"),
    ("view_next", "<leader>tab"),
    ("view_previous", "<leader>shift+tab"),
    ("view_toggle", "<leader>f"),
    ("board_left", "h,left"),
    ("board_down", "j,down"),
    ("board_up", "k,up"),
    ("board_right", "l,right"),
    ("board_next", "tab"),
    ("board_previous", "shift+tab"),
    ("board_open", "return"),
    ("board_back", "escape"),
    ("board_follow", "f"),
    ("board_compose", "i"),
    ("gate_allow_once", "y"),
    ("gate_allow_session", "a"),
    ("gate_deny", "n"),
];

const STOPS: [&str; 2] = ["session_interrupt", "interaction_stop"];

#[derive(Clone, Debug)]
pub(crate) struct Chord(Sequence);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Refusal {
    Held(&'static str),
    Reserved(&'static str),
    Leader,
    Typed,
    Unsaveable,
}

fn scope(name: &str) -> &str {
    const SCOPES: [&str; 16] = [
        "team_",
        "dialog.select.",
        "dialog.answer.",
        "dialog.autonomous.",
        "dialog.image.",
        "dialog.video.",
        "dialog.move_session.",
        "dialog.mcp.",
        "dialog.attachment.",
        "dialog.project_copy.",
        "dialog.prompt.",
        "diff_",
        "board_",
        "gate_",
        "workspaces.",
        "prompt.autocomplete.",
    ];
    if name == "diff_open" {
        return "";
    }
    SCOPES
        .into_iter()
        .find(|prefix| name.starts_with(prefix))
        .unwrap_or_default()
}

fn overlaps(first: &str, second: &str) -> bool {
    let shown_with_main = |other: &str| matches!(other, "board_" | "gate_");
    let (first, second) = (scope(first), scope(second));
    first == second
        || first.is_empty() && shown_with_main(second)
        || second.is_empty() && shown_with_main(first)
}

fn defaults(name: &str, leader: Option<&Stroke>) -> Vec<Sequence> {
    DEFAULTS
        .iter()
        .find(|(item, _)| *item == name)
        .and_then(|(_, fallback)| binding(&Value::from(*fallback)))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| item.sequence(leader))
        .collect()
}

fn usable(sequence: &Sequence, leader: Option<&Stroke>) -> bool {
    key(&sequence.stroke).is_some()
        && if sequence.leader {
            leader.is_some()
        } else {
            !Keymap::typed(sequence)
        }
}

fn saved(sequence: &Sequence) -> Option<Value> {
    let stroke = &sequence.stroke;
    if matches!(stroke.name.as_str(), "," | "+") {
        return (!sequence.leader).then(|| {
            serde_json::json!({
                "name": stroke.name,
                "ctrl": stroke.ctrl,
                "shift": stroke.shift,
                "meta": stroke.meta,
                "super": stroke.command,
                "hyper": stroke.hyper,
            })
        });
    }
    let text = [
        (stroke.ctrl, "ctrl"),
        (stroke.shift, "shift"),
        (stroke.meta, "alt"),
        (stroke.command, "super"),
        (stroke.hyper, "hyper"),
    ]
    .into_iter()
    .filter_map(|(on, modifier)| on.then_some(modifier))
    .chain([stroke.name.as_str()])
    .collect::<Vec<_>>()
    .join("+");
    Some(Value::from(if sequence.leader {
        format!("<leader>{text}")
    } else {
        text
    }))
}

fn platform_stroke(stroke: &Stroke, macos: bool) -> String {
    let name: String = match stroke.name.as_str() {
        "return" => "Return".into(),
        "escape" => "Esc".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "pageup" => "PgUp".into(),
        "pagedown" => "PgDn".into(),
        "delete" => "Del".into(),
        name => {
            let mut letters = name.chars();
            letters.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(letters).collect()
            })
        }
    };
    let modifiers = if macos {
        [
            (stroke.ctrl, "⌃"),
            (stroke.meta, "⌥"),
            (stroke.shift, "⇧"),
            (stroke.command, "⌘"),
            (stroke.hyper, "Hyper "),
        ]
    } else {
        [
            (stroke.ctrl, "Ctrl+"),
            (stroke.meta, "Alt+"),
            (stroke.shift, "Shift+"),
            (stroke.command, "Super+"),
            (stroke.hyper, "Hyper+"),
        ]
    };
    modifiers
        .into_iter()
        .filter_map(|(on, modifier)| on.then_some(modifier))
        .collect::<String>()
        + &name
}

const COMMANDS: &[(&str, Command)] = &[
    ("command_search", Command::Commands),
    ("workspace_index", Command::WorkspaceIndex),
    ("landscape_toggle", Command::Landscape),
    ("landscape_motion", Command::LandscapeMotion),
    ("chat_history", Command::RecordedHistory),
    ("chat_team", Command::Team),
    ("more_tools", Command::Tool(crate::tool_page::Kind::More)),
    ("help_show", Command::Help),
    ("sidebar_toggle", Command::Sidebar),
    ("session_new", Command::New),
    ("session_list", Command::Sessions),
    ("dot_thread_list", Command::DotThreads),
    ("session_fork", Command::Fork),
    ("session_rename", Command::Rename),
    ("session_share", Command::Share),
    ("session_compact", Command::Compact),
    ("session_queued_prompts", Command::Pending),
    ("session_child_first", Command::Subagents),
    ("swarm_board", Command::Swarm),
    ("interaction_stop", Command::InteractionStop),
    ("interaction_resume", Command::InteractionResume),
    ("interaction_panel", Command::Interaction),
    ("view_focus", Command::FocusSheet),
    ("view_board", Command::Board),
    ("view_timeline", Command::UnitTimeline),
    ("view_meetings", Command::Meetings),
    ("board_classic", Command::BoardMore),
    ("view_toggle", Command::BoardToggle),
    ("project_members", Command::ProjectMembers),
    ("app_exit", Command::Exit),
    ("model_list", Command::Models),
    ("model_cycle_recent", Command::ModelCycle),
    ("model_cycle_recent_reverse", Command::ModelCycleReverse),
    ("model_cycle_favorite", Command::FavoriteCycle),
    (
        "model_cycle_favorite_reverse",
        Command::FavoriteCycleReverse,
    ),
    ("mcp_list", Command::Mcp),
    ("agent_list", Command::Agents),
    ("agent_cycle", Command::AgentCycle),
    ("agent_cycle_reverse", Command::AgentCycleReverse),
    ("variant_cycle", Command::VariantCycle),
    ("messages_undo", Command::Undo),
    ("messages_redo", Command::Redo),
    ("scrollbar_toggle", Command::Scrollbar),
    ("session_background", Command::Background),
    ("session_child_cycle", Command::NextChild),
    ("session_child_cycle_reverse", Command::PreviousChild),
    ("session_parent", Command::Parent),
    ("session_quick_switch_1", Command::QuickSwitch(1)),
    ("session_quick_switch_2", Command::QuickSwitch(2)),
    ("session_quick_switch_3", Command::QuickSwitch(3)),
    ("session_quick_switch_4", Command::QuickSwitch(4)),
    ("session_quick_switch_5", Command::QuickSwitch(5)),
    ("session_quick_switch_6", Command::QuickSwitch(6)),
    ("session_quick_switch_7", Command::QuickSwitch(7)),
    ("session_quick_switch_8", Command::QuickSwitch(8)),
    ("session_quick_switch_9", Command::QuickSwitch(9)),
    ("messages_first", Command::FirstMessage),
    ("messages_last", Command::LastMessage),
    ("messages_last_user", Command::LastUser),
    ("messages_return", Command::ReturnPosition),
    ("prompt_stash", Command::Stash),
    ("prompt_stash_pop", Command::StashPop),
    ("prompt_stash_list", Command::StashList),
    ("session_find", Command::Find),
    ("messages_copy", Command::CopyLast),
    ("messages_menu", Command::MessageMenu),
    ("messages_line_up", Command::LineUp),
    ("messages_line_down", Command::LineDown),
    ("messages_half_page_up", Command::HalfPageUp),
    ("messages_half_page_down", Command::HalfPageDown),
    ("messages_next", Command::NextMessage),
    ("messages_previous", Command::PreviousMessage),
    ("messages_next_user", Command::NextUser),
    ("messages_previous_user", Command::PreviousUser),
    ("theme_switch_mode", Command::ThemeMode),
    ("theme_mode_lock", Command::ThemeLock),
    ("terminal_suspend", Command::Suspend),
    ("terminal_title_toggle", Command::TerminalTitle),
    ("app_toggle_animations", Command::Animations),
    ("app_toggle_file_context", Command::FileContext),
    ("app_toggle_diffwrap", Command::DiffWrap),
    ("app_toggle_paste_summary", Command::PasteSummary),
    ("docs_open", Command::Docs),
    ("diff_open", Command::Diff),
    ("editor_open", Command::Editor),
    ("prompt_editor_context_clear", Command::ClearEditorSelection),
    ("theme_list", Command::Themes),
    ("status_view", Command::Status),
    ("debug_view", Command::Debug),
    ("session_export", Command::Export),
    ("session_copy", Command::Copy),
    ("session_move", Command::Move),
    ("session_timeline", Command::Timeline),
    ("provider_connect", Command::Connect),
    ("variant_list", Command::Variants),
    ("display_thinking", Command::Thinking),
    ("prompt_skills", Command::Skills),
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct Stroke {
    name: String,
    ctrl: bool,
    shift: bool,
    meta: bool,
    command: bool,
    hyper: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Sequence {
    leader: bool,
    stroke: Stroke,
}

#[derive(Clone, Copy)]
pub(crate) enum SelectAction {
    Previous,
    Next,
    PageUp,
    PageDown,
    Home,
    End,
    Submit,
}

#[derive(Clone, Copy)]
pub(crate) enum WorkspaceAction {
    Back,
    Open,
    Delete,
    Forget,
    Refresh,
    AddFolder,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum MovePickerAction {
    New,
    Delete,
    Refresh,
}

const MOVE_PICKER_ACTIONS: [(&str, MovePickerAction); 3] = [
    ("dialog.move_session.refresh", MovePickerAction::Refresh),
    ("dialog.move_session.new", MovePickerAction::New),
    ("dialog.move_session.delete", MovePickerAction::Delete),
];

#[derive(Clone, Debug)]
pub(crate) struct Keymap {
    leader: Option<Stroke>,
    bindings: Vec<(&'static str, Vec<Sequence>)>,
    custom: std::collections::BTreeSet<&'static str>,
    invalid: std::collections::BTreeSet<&'static str>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self::new(&Value::Null)
    }
}

impl Keymap {
    pub(crate) fn new(overrides: &Value) -> Self {
        let leader = binding(&overrides["leader"])
            .filter(|items| items.len() <= 1)
            .unwrap_or_else(|| text("ctrl+x").unwrap_or_default())
            .into_iter()
            .find_map(|item| item.single());
        let mut custom = std::collections::BTreeSet::new();
        let mut invalid = std::collections::BTreeSet::new();
        let mut bindings: Vec<_> = DEFAULTS
            .iter()
            .map(|(name, _)| {
                let value = &overrides[*name];
                let parsed = binding(value);
                if parsed.is_none() && !value.is_null() {
                    invalid.insert(*name);
                }
                let Some(items) = parsed else {
                    return (*name, defaults(name, leader.as_ref()));
                };
                custom.insert(*name);
                let requested = !items.is_empty();
                let sequences: Vec<_> = items
                    .into_iter()
                    .filter_map(|item| item.sequence(leader.as_ref()))
                    .collect();
                if STOPS.contains(name)
                    && !sequences
                        .iter()
                        .any(|sequence| usable(sequence, leader.as_ref()))
                {
                    custom.remove(name);
                    invalid.insert(*name);
                    return (*name, defaults(name, leader.as_ref()));
                }
                if requested && sequences.iter().all(|item| key(&item.stroke).is_none()) {
                    invalid.insert(*name);
                    custom.remove(name);
                    return (*name, defaults(name, leader.as_ref()));
                }
                (*name, sequences)
            })
            .collect();
        if !custom.is_empty() {
            let assigned = bindings
                .iter()
                .filter(|(name, _)| custom.contains(name))
                .flat_map(|(name, keys)| {
                    keys.iter()
                        .filter(|key| {
                            !key.leader
                                && key.stroke.name.starts_with('f')
                                && key.stroke.name[1..].parse::<u8>().is_ok()
                        })
                        .map(|key| (*name, key.clone()))
                })
                .collect::<Vec<_>>();
            for (name, sequences) in &mut bindings {
                if !custom.contains(name) {
                    sequences.retain(|key| {
                        !assigned
                            .iter()
                            .any(|(owner, taken)| taken == key && overlaps(name, owner))
                    });
                }
            }
        }
        Self {
            leader,
            bindings,
            custom,
            invalid,
        }
    }

    pub(crate) fn names() -> impl Iterator<Item = &'static str> {
        DEFAULTS.iter().map(|(name, _)| *name)
    }

    pub(crate) fn is_invalid(&self, name: &str) -> bool {
        self.invalid.contains(name)
    }

    pub(crate) fn capture(&self, leader: bool, pressed_key: &Key) -> Option<Chord> {
        let stroke = pressed(pressed_key)?;
        key(&stroke)?;
        Some(Chord(Sequence { leader, stroke }))
    }

    fn refuses(&self, name: &str, sequence: &Sequence) -> Option<Refusal> {
        let default = defaults(name, self.leader.as_ref());
        if !sequence.leader && self.leader.as_ref() == Some(&sequence.stroke) {
            return Some(Refusal::Leader);
        }
        if let Some((holder, _)) = self.bindings.iter().find(|(other, sequences)| {
            *other != name
                && overlaps(name, other)
                && sequences.contains(sequence)
                && !(default.contains(sequence)
                    && defaults(other, self.leader.as_ref()).contains(sequence))
        }) {
            return Some(Refusal::Held(holder));
        }
        let stroke = &sequence.stroke;
        let control_only = !sequence.leader
            && stroke.ctrl
            && !stroke.shift
            && !stroke.meta
            && !stroke.command
            && !stroke.hyper;
        if control_only && scope(name).is_empty() && !default.contains(sequence) {
            if stroke.name == "q" {
                return Some(Refusal::Reserved("Queue prompt"));
            }
            if stroke.name == "r" {
                return Some(Refusal::Reserved("Refresh"));
            }
        }
        (Self::typed(sequence) && scope(name).is_empty() && !default.iter().any(Self::typed))
            .then_some(Refusal::Typed)
    }

    pub(crate) fn plan_record(&self, name: &str, chord: &Chord) -> Result<Value, Refusal> {
        if let Some(refusal) = self.refuses(name, &chord.0) {
            return Err(refusal);
        }
        let value = saved(&chord.0).ok_or(Refusal::Unsaveable)?;
        let parsed: Vec<_> = binding(&value)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|item| item.sequence(self.leader.as_ref()))
            .collect();
        if parsed != [chord.0.clone()] {
            return Err(Refusal::Unsaveable);
        }
        Ok(value)
    }

    pub(crate) fn blocks_reset(&self, name: &str) -> Option<(Chord, Refusal)> {
        defaults(name, self.leader.as_ref())
            .into_iter()
            .find_map(|sequence| match self.refuses(name, &sequence) {
                Some(refusal @ Refusal::Held(_)) => Some((Chord(sequence), refusal)),
                _ => None,
            })
    }

    pub(crate) fn plan_unbind(&self, name: &str) -> Option<Value> {
        (!STOPS.contains(&name)).then(|| Value::from("none"))
    }

    fn platform_sequence(&self, sequence: &Sequence, macos: bool) -> Option<String> {
        let stroke = platform_stroke(&sequence.stroke, macos);
        if !sequence.leader {
            return Some(stroke);
        }
        self.leader_label(macos)
            .map(|leader| format!("{leader} {stroke}"))
    }

    pub(crate) fn leader_label(&self, macos: bool) -> Option<String> {
        self.leader
            .as_ref()
            .map(|leader| platform_stroke(leader, macos))
    }

    pub(crate) fn chord_label(&self, chord: &Chord, macos: bool) -> String {
        self.platform_sequence(&chord.0, macos).unwrap_or_default()
    }

    pub(crate) fn platform(&self, name: &str, macos: bool) -> String {
        let mut items = Vec::new();
        for sequence in self.sequences(name) {
            if key(&sequence.stroke).is_none() {
                continue;
            }
            if let Some(item) = self.platform_sequence(sequence, macos)
                && !items.contains(&item)
            {
                items.push(item);
            }
        }
        items.join(", ")
    }

    pub(crate) fn is_custom(&self, name: &str) -> bool {
        self.custom.contains(name)
    }

    pub(crate) fn leader(&self, key: &Key) -> bool {
        self.leader.is_some() && self.leader == pressed(key)
    }

    pub(crate) fn commands(&self, leader: bool, key: &Key) -> Vec<&'static str> {
        let Some(stroke) = pressed(key) else {
            return Vec::new();
        };
        let sequence = Sequence { leader, stroke };
        let mut commands: Vec<_> = self
            .bindings
            .iter()
            .filter(|(_, sequences)| sequences.contains(&sequence))
            .map(|(name, _)| *name)
            .collect();
        if leader && commands.len() > 1 {
            commands.sort_by_key(|name| !self.custom.contains(name));
        }
        commands
    }

    /// Whether the user's own settings give this key to a command.
    pub(crate) fn user_bound(&self, key: &Key) -> bool {
        let defaults = Self::default();
        let shipped = defaults.commands(false, key);
        self.commands(false, key)
            .iter()
            .any(|name| !shipped.contains(name))
    }

    pub(crate) fn uses_leader(&self, name: &str) -> bool {
        self.sequences(name).iter().any(|sequence| sequence.leader)
    }

    pub(crate) fn move_picker_uses_leader(&self) -> bool {
        MOVE_PICKER_ACTIONS
            .iter()
            .any(|(name, _)| self.uses_leader(name))
    }

    pub(crate) fn move_picker(&self, leader: bool, key: &Key) -> Option<MovePickerAction> {
        let commands = self.commands(leader, key);
        MOVE_PICKER_ACTIONS
            .into_iter()
            .find_map(|(name, action)| commands.contains(&name).then_some(action))
    }

    pub(crate) fn child_answer_uses_leader(&self) -> bool {
        [
            "input_submit",
            "prompt_submit",
            "input_newline",
            "input_undo",
            "input_redo",
            "input_word_forward",
            "input_word_backward",
            "input_delete_word_forward",
        ]
        .into_iter()
        .any(|name| self.uses_leader(name))
    }

    pub(crate) fn prediction_hint(&self, hide_right: bool) -> String {
        let hidden = pressed(&Key::Right)
            .filter(|_| hide_right)
            .map(|stroke| Sequence {
                leader: false,
                stroke,
            });
        self.shown("prompt.prediction.accept", hidden.as_slice())
    }

    pub(crate) fn dialog_prompt_submit(&self, key: &Key, prefixed: bool) -> bool {
        self.commands(prefixed, key).contains(&DIALOG_PROMPT_SUBMIT)
    }

    pub(crate) fn dialog_prompt_hint(&self) -> String {
        self.display(DIALOG_PROMPT_SUBMIT).replace("enter", "Enter")
    }

    const SELECT_ACTIONS: [(&'static str, SelectAction); 7] = [
        ("dialog.select.prev", SelectAction::Previous),
        ("dialog.select.next", SelectAction::Next),
        ("dialog.select.page_up", SelectAction::PageUp),
        ("dialog.select.page_down", SelectAction::PageDown),
        ("dialog.select.home", SelectAction::Home),
        ("dialog.select.end", SelectAction::End),
        ("dialog.select.submit", SelectAction::Submit),
    ];

    pub(crate) fn select_uses_leader(&self) -> bool {
        Self::SELECT_ACTIONS
            .iter()
            .any(|(name, _)| self.uses_leader(name))
    }

    pub(crate) fn select_in_scope(&self, prefixed: bool, key: &Key) -> Option<SelectAction> {
        self.commands(prefixed, key).into_iter().find_map(|name| {
            Self::SELECT_ACTIONS
                .iter()
                .find(|(control, _)| *control == name)
                .map(|(_, action)| *action)
        })
    }

    pub(crate) fn workspace(&self, leader: bool, key: &Key) -> Option<WorkspaceAction> {
        self.commands(leader, key).into_iter().find_map(|name| {
            Some(match name {
                "workspaces.back" => WorkspaceAction::Back,
                "workspaces.open" => WorkspaceAction::Open,
                "workspaces.delete" => WorkspaceAction::Delete,
                "workspaces.forget" => WorkspaceAction::Forget,
                "workspaces.refresh" => WorkspaceAction::Refresh,
                "workspaces.add_folder" => WorkspaceAction::AddFolder,
                _ => return None,
            })
        })
    }

    pub(crate) fn diff_key(&self, key: &Key) -> Option<Key> {
        if let Some(mapped) = self.commands(false, key).into_iter().find_map(|name| {
            Some(match name {
                "diff_close" => Key::Escape,
                "diff_toggle" => Key::Enter,
                "diff_expand" => Key::Right,
                "diff_expand_all" => Key::Char('E'),
                "diff_collapse" => Key::Left,
                "diff_switch_focus" => Key::Tab,
                "diff_next_hunk" => Key::Char(']'),
                "diff_previous_hunk" => Key::Char('['),
                "diff_next_file" => Key::Char('n'),
                "diff_previous_file" => Key::Char('p'),
                "diff_toggle_file_tree" => Key::Char('b'),
                "diff_single_patch" => Key::Char('s'),
                "diff_switch_source" => Key::Char('d'),
                "diff_toggle_view" => Key::Char('v'),
                "diff_help" => Key::Char('?'),
                _ => return None,
            })
        }) {
            return Some(mapped);
        }
        match key {
            Key::Escape
            | Key::Enter
            | Key::Left
            | Key::Right
            | Key::Tab
            | Key::Char('q' | ' ' | 'E' | '[' | ']' | 'n' | 'p' | 'b' | 's' | 'd' | 'v' | '?') => {
                None
            }
            _ => Some(key.clone()),
        }
    }

    pub(crate) fn display(&self, name: &str) -> String {
        self.shown(name, &[])
    }

    fn shown(&self, name: &str, hidden: &[Sequence]) -> String {
        let mut items = Vec::new();
        for sequence in self.sequences(name) {
            if hidden.contains(sequence) || key(&sequence.stroke).is_none() {
                continue;
            }
            let item = match (&self.leader, sequence.leader) {
                (Some(leader), true) => format!("{} {}", show(leader), show(&sequence.stroke)),
                (None, true) => continue,
                (_, false) => show(&sequence.stroke),
            };
            let item = item.replace("ctrl+", "⌃");
            if !items.contains(&item) {
                items.push(item);
            }
        }
        items.join(", ")
    }

    fn typed(sequence: &Sequence) -> bool {
        let stroke = &sequence.stroke;
        !sequence.leader
            && !stroke.ctrl
            && !stroke.meta
            && !stroke.command
            && !stroke.hyper
            && stroke.name.chars().count() == 1
    }

    /// The first binding that reads as a key label, skipping bare printable strokes when the
    /// composer would type them.
    pub(crate) fn label(&self, name: &str, typing: bool) -> Option<String> {
        let hidden = if typing {
            self.sequences(name)
                .iter()
                .filter(|sequence| Self::typed(sequence))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let shown = self.shown(name, &hidden);
        let first = shown.split(", ").next().unwrap_or_default();
        (!first.is_empty()).then(|| first.to_owned())
    }

    /// The key events that perform a binding, leader first, skipping bare printable strokes
    /// when the composer would type them.
    pub(crate) fn replay(&self, name: &str, typing: bool) -> Option<Vec<Key>> {
        self.sequences(name)
            .iter()
            .filter(|sequence| !(typing && Self::typed(sequence)))
            .find_map(|sequence| {
                let stroke = key(&sequence.stroke)?;
                if !sequence.leader {
                    return Some(vec![stroke]);
                }
                Some(vec![key(self.leader.as_ref()?)?, stroke])
            })
    }

    pub(crate) fn after_leader(&self, name: &str) -> Option<String> {
        self.leader.as_ref()?;
        self.sequences(name)
            .iter()
            .filter(|seq| seq.leader)
            .find_map(|seq| {
                let pressed = key(&seq.stroke)?;
                if self.commands(true, &pressed).first().copied() != Some(name) {
                    return None;
                }
                Some(match pressed {
                    Key::Char(ch) if !ch.is_whitespace() => ch.to_string(),
                    _ => show(&seq.stroke).replace("ctrl+", "⌃"),
                })
            })
    }

    fn sequences(&self, name: &str) -> &[Sequence] {
        self.bindings
            .iter()
            .find(|(item, _)| *item == name)
            .map_or(&[], |(_, sequences)| sequences.as_slice())
    }

    pub(crate) fn keys_pane_hints(&self) -> Vec<(&'static KeysHint, Option<String>)> {
        KEYS_PANE_HINTS
            .iter()
            .map(|hint| {
                let accelerator = hint
                    .command
                    .map(|name| self.display(name))
                    .filter(|display| !display.is_empty())
                    .filter(|display| display != &hint.key.to_string());
                (hint, accelerator)
            })
            .collect()
    }

    pub(crate) fn keys_pane_action(&self, key: &Key) -> Option<KeysAction> {
        let Key::Char(ch) = key else {
            return None;
        };
        let needle = ch.to_ascii_lowercase();
        KEYS_PANE_HINTS
            .iter()
            .find(|hint| hint.key == needle)
            .map(|hint| hint.action)
    }

    pub(crate) fn shell_kill_hint(&self) -> String {
        let led = self.led("⌃x k");
        if led.is_empty() {
            self.display("shell_output_kill")
        } else {
            led
        }
    }

    pub(crate) fn shell_back_hint(&self) -> String {
        if self.is_custom("shell_output_back") {
            self.display("shell_output_back")
        } else {
            "Esc".into()
        }
    }

    pub(crate) fn led(&self, text: &str) -> String {
        let Some(rest) = text.strip_prefix("⌃x ") else {
            return text.to_owned();
        };
        self.leader.as_ref().map_or_else(String::new, |leader| {
            format!("{} {rest}", show(leader).replace("ctrl+", "⌃"))
        })
    }
}

pub(crate) fn command(name: &str) -> Option<Command> {
    COMMANDS
        .iter()
        .find(|(item, _)| *item == name)
        .map(|(_, command)| *command)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum KeysAction {
    Board,
    Focus,
    Timeline,
    Sessions,
    Projects,
    Team,
    Subagents,
    Shells,
    Context,
    Usage,
    Inbox,
    Meetings,
    Voice,
    Settings,
    Dots,
    Monitor,
    Scrap,
    ToggleImages,
    Screens,
    Companion,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct KeysHint {
    pub key: char,
    pub label: &'static str,
    pub action: KeysAction,
    pub command: Option<&'static str>,
}

pub(crate) const KEYS_PANE_HINTS: &[KeysHint] = &[
    KeysHint {
        key: '1',
        label: "Board",
        action: KeysAction::Board,
        command: Some("view_board"),
    },
    KeysHint {
        key: '2',
        label: "Focus",
        action: KeysAction::Focus,
        command: Some("view_focus"),
    },
    KeysHint {
        key: '3',
        label: "Timeline",
        action: KeysAction::Timeline,
        command: Some("view_timeline"),
    },
    KeysHint {
        key: 's',
        label: "Sessions",
        action: KeysAction::Sessions,
        command: Some("session_list"),
    },
    KeysHint {
        key: 'p',
        label: "Projects",
        action: KeysAction::Projects,
        command: None,
    },
    KeysHint {
        key: 't',
        label: "Team",
        action: KeysAction::Team,
        command: None,
    },
    KeysHint {
        key: 'a',
        label: "Subagents",
        action: KeysAction::Subagents,
        command: None,
    },
    KeysHint {
        key: 'x',
        label: "Shells",
        action: KeysAction::Shells,
        command: None,
    },
    KeysHint {
        key: 'c',
        label: "Context",
        action: KeysAction::Context,
        command: None,
    },
    KeysHint {
        key: 'u',
        label: "Usage",
        action: KeysAction::Usage,
        command: None,
    },
    KeysHint {
        key: 'i',
        label: "Decision inbox",
        action: KeysAction::Inbox,
        command: None,
    },
    KeysHint {
        key: 'm',
        label: "Meetings",
        action: KeysAction::Meetings,
        command: None,
    },
    KeysHint {
        key: 'v',
        label: "Voice & audio",
        action: KeysAction::Voice,
        command: None,
    },
    KeysHint {
        key: ',',
        label: "Settings",
        action: KeysAction::Settings,
        command: None,
    },
    KeysHint {
        key: 'd',
        label: "Dot threads",
        action: KeysAction::Dots,
        command: Some("dot_thread_list"),
    },
    KeysHint {
        key: 'r',
        label: "Runtime monitor",
        action: KeysAction::Monitor,
        command: Some("debug_view"),
    },
    KeysHint {
        key: 'b',
        label: "Scrap",
        action: KeysAction::Scrap,
        command: None,
    },
    KeysHint {
        key: 'g',
        label: "Toggle image mode",
        action: KeysAction::ToggleImages,
        command: None,
    },
    KeysHint {
        key: '/',
        label: "All screens",
        action: KeysAction::Screens,
        command: None,
    },
    KeysHint {
        key: 'w',
        label: "Web & Desktop",
        action: KeysAction::Companion,
        command: None,
    },
];

pub(crate) fn footer(app: &App, command: Command, fallback: &str) -> String {
    let Some((name, _)) = COMMANDS.iter().find(|(_, item)| *item == command) else {
        return app.keymap.led(fallback);
    };
    app.keymap.shown(name, &[])
}

enum Item {
    Text(String),
    Stroke(Stroke),
}

impl Item {
    fn single(self) -> Option<Stroke> {
        match self {
            Item::Stroke(stroke) => Some(stroke),
            Item::Text(text) => match strokes(&text)?.as_slice() {
                [(false, stroke)] => Some(stroke.clone()),
                _ => None,
            },
        }
    }

    fn sequence(self, leader: Option<&Stroke>) -> Option<Sequence> {
        let parts = match self {
            Item::Stroke(stroke) => vec![(false, stroke)],
            Item::Text(text) => strokes(&text)?,
        };
        match parts.as_slice() {
            [(token, stroke)] => Some(Sequence {
                leader: *token,
                stroke: stroke.clone(),
            }),
            [(false, first), (false, stroke)] if Some(first) == leader => Some(Sequence {
                leader: true,
                stroke: stroke.clone(),
            }),
            _ => None,
        }
    }
}

fn binding(value: &Value) -> Option<Vec<Item>> {
    match value {
        Value::Bool(false) => Some(Vec::new()),
        Value::String(value) if value == "none" => Some(Vec::new()),
        Value::Array(items) => items
            .iter()
            .map(entry)
            .collect::<Option<Vec<_>>>()
            .map(|items| items.into_iter().flatten().collect()),
        value => entry(value),
    }
}

fn entry(value: &Value) -> Option<Vec<Item>> {
    match value {
        Value::String(value) => text(value),
        Value::Object(object) => match object.get("key") {
            Some(Value::String(value)) => text(value),
            Some(Value::Object(object)) => Some(vec![Item::Stroke(object_stroke(object)?)]),
            Some(_) => None,
            None => Some(vec![Item::Stroke(object_stroke(object)?)]),
        },
        _ => None,
    }
}

fn text(value: &str) -> Option<Vec<Item>> {
    let parts = value.split(',').map(str::trim).collect::<Vec<_>>();
    if parts.iter().any(|part| part.is_empty()) {
        return None;
    }
    parts
        .into_iter()
        .map(|part| strokes(part).map(|_| Item::Text(part.to_owned())))
        .collect()
}

fn strokes(text: &str) -> Option<Vec<(bool, Stroke)>> {
    let (token, rest) = match text.get(..8) {
        Some(head) if head.eq_ignore_ascii_case("<leader>") => (true, text[8..].trim()),
        _ => (false, text),
    };
    if rest.starts_with('<') && rest.len() > 1 {
        return None;
    }
    let parts = rest
        .split_whitespace()
        .map(stroke)
        .collect::<Option<Vec<_>>>()?;
    match (token, parts.as_slice()) {
        (_, []) => None,
        (true, [stroke]) => Some(vec![(true, stroke.clone())]),
        (true, _) => Some(Vec::new()),
        (false, _) => Some(parts.into_iter().map(|stroke| (false, stroke)).collect()),
    }
}

fn stroke(text: &str) -> Option<Stroke> {
    let mut stroke = Stroke {
        name: String::new(),
        ctrl: false,
        shift: false,
        meta: false,
        command: false,
        hyper: false,
    };
    for part in text
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => stroke.ctrl = true,
            "shift" => stroke.shift = true,
            "meta" | "alt" | "option" => stroke.meta = true,
            "super" => stroke.command = true,
            "hyper" => stroke.hyper = true,
            _ if !stroke.name.is_empty() => return None,
            _ => stroke.name = name(part, &mut stroke.shift),
        }
    }
    (!stroke.name.is_empty()).then_some(stroke)
}

fn name(part: &str, shift: &mut bool) -> String {
    let mut chars = part.chars();
    if let (Some(letter), None) = (chars.next(), chars.next())
        && letter.is_ascii_uppercase()
    {
        *shift = true;
        return letter.to_ascii_lowercase().to_string();
    }
    let lower = part.to_lowercase();
    match lower.as_str() {
        "comma" => ",".into(),
        "enter" => "return".into(),
        "esc" => "escape".into(),
        "pgdown" => "pagedown".into(),
        "pgup" => "pageup".into(),
        _ => lower,
    }
}

fn object_stroke(object: &Map<String, Value>) -> Option<Stroke> {
    let flag = |field: &str| match object.get(field) {
        None => Some(false),
        Some(Value::Bool(value)) => Some(*value),
        Some(_) => None,
    };
    let mut shift = flag("shift")?;
    let name = name(object.get("name")?.as_str()?.trim(), &mut shift);
    (!name.is_empty()).then_some(Stroke {
        name,
        ctrl: flag("ctrl")?,
        shift,
        meta: flag("meta")?,
        command: flag("super")?,
        hyper: flag("hyper")?,
    })
}

fn pressed(key: &Key) -> Option<Stroke> {
    let (name, mods) = key.stroke()?;
    Some(Stroke {
        name,
        ctrl: mods.ctrl,
        shift: mods.shift,
        meta: mods.alt,
        command: mods.command,
        hyper: mods.hyper,
    })
}

fn key(stroke: &Stroke) -> Option<Key> {
    let key = terminal::chord(
        &stroke.name,
        Mods {
            ctrl: stroke.ctrl,
            shift: stroke.shift,
            alt: stroke.meta,
            command: stroke.command,
            hyper: stroke.hyper,
        },
    )?;
    (pressed(&key).as_ref() == Some(stroke)).then_some(key)
}

fn show(stroke: &Stroke) -> String {
    let name = match stroke.name.as_str() {
        "return" => "enter",
        "up" => "↑",
        "down" => "↓",
        "left" => "←",
        "right" => "→",
        "pageup" => "pgup",
        "pagedown" => "pgdn",
        "delete" => "del",
        name => name,
    };
    [
        (stroke.ctrl, "ctrl"),
        (stroke.shift, "shift"),
        (stroke.meta, "alt"),
        (stroke.command, "super"),
        (stroke.hyper, "hyper"),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, modifier)| modifier)
    .chain([name])
    .collect::<Vec<_>>()
    .join("+")
}

#[cfg(test)]
mod tests {
    use super::{Keymap, KeysAction, command};
    use crate::palette::Command;
    use crate::terminal::{Key, Mods, chord};
    use serde_json::json;

    #[test]
    fn defaults_follow_the_bun_keybinds() {
        let keys = Keymap::default();
        assert!(keys.leader(&Key::Ctrl('x')));
        assert_eq!(
            keys.commands(false, &Key::Ctrl('p')),
            [
                "command_list",
                "prompt.autocomplete.prev",
                "dialog.select.prev"
            ]
        );
        assert_eq!(
            keys.commands(false, &Key::Tab),
            [
                "team_next",
                "prompt.autocomplete.complete",
                "dialog.image.next",
                "agent_cycle",
                "projects.home",
                "dialog.project_copy.generate",
                "diff_switch_focus",
                "board_next"
            ]
        );
        assert_eq!(
            keys.commands(false, &Key::Function(2, true)),
            ["model_cycle_recent_reverse"]
        );
        assert_eq!(keys.commands(true, &Key::Char('q')), ["app_exit"]);
        assert_eq!(
            keys.commands(true, &Key::Char('Q')),
            ["session_queued_prompts"]
        );
        assert_eq!(keys.commands(true, &Key::Down), ["session_child_first"]);
        assert_eq!(
            keys.commands(false, &Key::Down),
            [
                "chat_prompt_next",
                "session_child_first",
                "prompt.autocomplete.next",
                "history_next",
                "input_move_down",
                "dialog.select.next",
                "board_down"
            ]
        );
        assert_eq!(keys.commands(false, &Key::Char('q')), ["diff_close"]);
        assert_eq!(keys.display("session_child_first"), "↓, ⌃x ↓");
        assert_eq!(keys.display("app_exit"), "⌃c, ⌃d, ⌃x q");
        assert_eq!(keys.display("model_cycle_recent_reverse"), "shift+f2");
        assert_eq!(keys.display("messages_page_up"), "pgup, ⌃alt+b");
        assert_eq!(keys.display("mcp_list"), "");
        assert_eq!(keys.display("details_toggle"), "");
        assert_eq!(keys.display("board_details"), "");
    }

    #[test]
    fn modified_default_strokes_match_and_show() {
        let keys = Keymap::default();
        let stroke = |name: &str, ctrl: bool, shift: bool, alt: bool| {
            chord(
                name,
                Mods {
                    ctrl,
                    shift,
                    alt,
                    ..Mods::default()
                },
            )
            .unwrap()
        };
        for (key, command) in [
            (stroke("end", false, false, true), "messages_last_user"),
            (stroke("home", false, false, true), "messages_first"),
            (stroke("g", true, false, true), "messages_last"),
            (stroke("g", true, true, false), "session_find"),
            (stroke("b", true, false, true), "messages_page_up"),
            (stroke("f", true, false, true), "messages_page_down"),
            (stroke("y", true, false, true), "messages_line_up"),
            (stroke("e", true, false, true), "messages_line_down"),
            (stroke("u", true, false, true), "messages_half_page_up"),
            (stroke("d", true, false, true), "messages_half_page_down"),
            (stroke("down", false, false, true), "messages_next"),
            (stroke("up", false, false, true), "messages_previous"),
            (stroke("down", false, true, true), "messages_next_user"),
            (stroke("up", false, true, true), "messages_previous_user"),
        ] {
            assert_eq!(keys.commands(false, &key), [command]);
        }
        assert_eq!(keys.display("messages_first"), "⌃g, home, alt+home");
        assert_eq!(keys.display("messages_last"), "⌃alt+g, end");
        assert_eq!(keys.display("messages_last_user"), "alt+end");
        assert_eq!(keys.display("session_find"), "⌃shift+g");
        assert_eq!(keys.display("messages_next_user"), "shift+alt+↓");
        let rebound = Keymap::new(&json!({
            "session_new": "super+n, hyper+f5, ctrl+h, f13, ctrl+bogus",
        }));
        assert_eq!(rebound.display("session_new"), "super+n, hyper+f5, ⌃h, f13");
        assert_eq!(
            rebound.commands(false, &Key::Function(13, false)),
            ["session_new"]
        );
    }

    #[test]
    fn overrides_replace_defaults_with_alternatives_and_none() {
        let keys = Keymap::new(&json!({
            "leader": "ctrl+a",
            "command_list": "ctrl+k, <leader>K",
            "model_list": ["f2", {"key": "<leader>o"}],
            "mcp_list": {"name": "y", "ctrl": true},
            "session_new": "ctrl+a N",
            "session_list": "g g, Esc",
            "agent_cycle": "none",
            "variant_cycle": false,
            "unknown_command": "ctrl+y",
        }));
        assert!(keys.leader(&Key::Ctrl('a')));
        assert!(!keys.leader(&Key::Ctrl('x')));
        assert_eq!(
            keys.commands(false, &Key::Ctrl('p')),
            ["prompt.autocomplete.prev", "dialog.select.prev"]
        );
        assert_eq!(
            keys.commands(false, &Key::Ctrl('k')),
            ["command_list", "input_delete_to_line_end"]
        );
        assert_eq!(keys.commands(true, &Key::Char('K')), ["command_list"]);
        assert_eq!(keys.commands(true, &Key::Char('k')), ["dot_thread_list"]);
        assert_eq!(
            keys.commands(false, &Key::Function(2, false)),
            ["model_list"]
        );
        assert_eq!(
            keys.commands(true, &Key::Char('o')),
            ["model_list", "messages_copy"]
        );
        assert!(keys.commands(true, &Key::Char('m')).is_empty());
        assert_eq!(keys.commands(false, &Key::Ctrl('y')), ["mcp_list"]);
        assert_eq!(keys.commands(true, &Key::Char('N')), ["session_new"]);
        assert_eq!(
            keys.commands(false, &Key::Escape),
            [
                "session_list",
                "session_interrupt",
                "prompt.autocomplete.hide",
                "shell_output_back",
                "workspaces.back",
                "diff_close",
                "board_back"
            ]
        );
        assert_eq!(
            keys.commands(false, &Key::Tab),
            [
                "team_next",
                "prompt.autocomplete.complete",
                "dialog.image.next",
                "projects.home",
                "dialog.project_copy.generate",
                "diff_switch_focus",
                "board_next"
            ]
        );
        assert!(keys.commands(false, &Key::Ctrl('t')).is_empty());
        assert_eq!(keys.display("command_list"), "⌃k, ⌃a shift+k");
        assert_eq!(keys.display("session_list"), "escape");
        assert_eq!(keys.display("session_child_first"), "↓, ⌃a ↓");
        assert_eq!(keys.led("⌃x r"), "⌃a r");
    }

    #[test]
    fn invalid_entries_keep_their_defaults() {
        let keys = Keymap::new(&json!({
            "leader": 7,
            "command_list": 5,
            "session_list": "ctrl+,,x",
            "model_list": "ctrl+shift",
            "agent_list": ["<leader>z", 3],
            "help_show": "<bogus>h",
            "mcp_list": {"name": "y", "ctrl": "yes"},
            "session_new": {"key": 1},
        }));
        assert!(keys.leader(&Key::Ctrl('x')));
        assert_eq!(
            keys.commands(false, &Key::Ctrl('p')),
            [
                "command_list",
                "prompt.autocomplete.prev",
                "dialog.select.prev"
            ]
        );
        assert_eq!(keys.commands(true, &Key::Char('l')), ["session_list"]);
        assert_eq!(keys.commands(true, &Key::Char('m')), ["model_list"]);
        assert_eq!(keys.commands(true, &Key::Char('a')), ["agent_list"]);
        assert!(keys.commands(true, &Key::Char('z')).is_empty());
        assert_eq!(keys.commands(true, &Key::Char('?')), ["help_show"]);
        assert_eq!(
            keys.commands(false, &Key::Function(1, false)),
            ["help_show"]
        );
        assert_eq!(keys.commands(true, &Key::Char('n')), ["session_new"]);
        assert_eq!(keys.display("mcp_list"), "");
    }

    #[test]
    fn an_unset_leader_disables_leader_sequences() {
        let keys = Keymap::new(&json!({"leader": "none"}));
        assert!(!keys.leader(&Key::Ctrl('x')));
        assert_eq!(keys.display("session_child_first"), "↓");
        assert_eq!(keys.display("session_list"), "");
        assert_eq!(keys.led("⌃x r"), "");
    }

    #[test]
    fn keys_pane_hints_are_context_only_and_preserve_overrides() {
        let keys = Keymap::new(&json!({
            "dot_thread_list": "<leader>y",
        }));
        let keys_commands: Vec<&'static str> = super::KEYS_PANE_HINTS
            .iter()
            .filter_map(|hint| hint.command)
            .collect();
        for ch in ['d', 'r', 'b', 'g'] {
            let bound = keys.commands(false, &Key::Char(ch));
            assert!(
                bound.iter().all(|cmd| !keys_commands.contains(cmd)),
                "keys pane hint '{ch}' must not bind a global keys-pane command: {bound:?}"
            );
            let allowed: &[&str] = match ch {
                'd' => &["diff_switch_source"],
                'r' => &[
                    "chat_running",
                    crate::composer::ANSWER,
                    "dialog.image.retry",
                    "dialog.video.retry",
                    "dialog.answer.reset",
                    "dialog.autonomous.default_reset",
                ],
                'b' => &[
                    "workspace_index",
                    "dialog.answer.baseline",
                    "diff_toggle_file_tree",
                ],
                _ => &[],
            };
            assert_eq!(bound, allowed, "unexpected bare binding for '{ch}'");
        }
        assert_eq!(
            keys.keys_pane_action(&Key::Char('d')),
            Some(KeysAction::Dots)
        );
        assert_eq!(
            keys.keys_pane_action(&Key::Char('D')),
            Some(KeysAction::Dots)
        );
        assert_eq!(
            keys.keys_pane_action(&Key::Char('r')),
            Some(KeysAction::Monitor)
        );
        assert_eq!(
            keys.keys_pane_action(&Key::Char('b')),
            Some(KeysAction::Scrap)
        );
        assert_eq!(
            keys.keys_pane_action(&Key::Char('g')),
            Some(KeysAction::ToggleImages)
        );
        let hints = keys.keys_pane_hints();
        let dot = hints.iter().find(|(hint, _)| hint.key == 'd').unwrap();
        assert_eq!(dot.0.key, 'd');
        assert_eq!(dot.1.as_deref(), Some("⌃x y"));
        let monitor = hints.iter().find(|(hint, _)| hint.key == 'r').unwrap();
        assert_eq!(monitor.0.key, 'r');
        assert_eq!(monitor.1, None);
        for action in [KeysAction::Projects, KeysAction::Subagents] {
            let entry = hints
                .iter()
                .find(|(hint, _)| hint.action == action)
                .unwrap();
            assert_eq!(entry.0.command, None);
            assert_eq!(entry.1, None);
        }
    }

    #[test]
    fn screens_and_command_search_have_separate_bindings() {
        assert_eq!(command("command_search"), Some(Command::Commands));
        assert_eq!(command("command_list"), None);
        let keys = Keymap::default();
        assert_eq!(
            keys.commands(false, &Key::Function(2, false)),
            ["command_list"]
        );
        assert_eq!(keys.commands(true, &Key::Char('/')), ["command_search"]);
        assert_eq!(
            keys.commands(false, &Key::Function(11, false)),
            ["model_cycle_recent"]
        );
    }
}
