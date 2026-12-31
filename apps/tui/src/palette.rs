use crate::{dialog::SelectOption, session::App, wire};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Files,
    Overview,
    Machines,
    Sessions,
    New,
    Meetings,
    Refresh,
    Share,
    Rename,
    Fork,
    GoalToggle,
    Compact,
    Context,
    SessionMemory,
    Undo,
    Redo,
    GoalSet,
    GoalStop,
    Defer,
    Sandbox,
    Sidebar,
    Terminals,
    ApprovalManual,
    ApprovalApproveForMe,
    ApprovalAuto,
    Approval,
    Reviews,
    DecisionHistory,
    Pending,
    RetrySend,
    DiscardSend,
    Changes,
    RetryChanges,
    Shells,
    Running,
    Team,
    RecordedHistory,
    WorkspaceIndex,
    Landscape,
    LandscapeMotion,
    Processes,
    Models,
    Agents,
    Mcp,
    Subagents,
    Swarm,
    AgentCycle,
    AgentCycleReverse,
    ModelCycle,
    ModelCycleReverse,
    FavoriteCycle,
    FavoriteCycleReverse,
    VariantCycle,
    Help,
    Commands,
    Exit,
    Update,
    Projects,
    Workspaces,
    Editor,
    ClearEditorSelection,
    Skills,
    Btw,
    BtwSend,
    Suggest,
    Prompt,
    Move,
    Cd,
    Connect,
    Settings,
    Status,
    Plugins,
    Pair,
    Debug,
    Scrap,
    FrontendRoute(usize, usize),
    Dots,
    DotThreads,
    KeepAwake,
    RemoteToggle,
    MeetingDefaults,
    MachinePairing,
    Privacy,
    StartSource,
    ComposerExample,
    MotionExample,
    Docs,
    Timeline,
    Daybreak,
    Thinking,
    Copy,
    Export,
    ExportAttachment,
    Themes,
    Variants,
    Diff,
    FirstMessage,
    LastMessage,
    LastUser,
    ReturnPosition,
    Scrollbar,
    Grouping,
    Background,
    Interrupt,
    Steer,
    Parent,
    NextChild,
    PreviousChild,
    QuickSwitch(usize),
    Stash,
    StashPop,
    StashList,
    Find,
    SessionSkills,
    CopyLast,
    MessageMenu,
    RefreshProviders,
    Telemetry,
    ThemeMode,
    ThemeLock,
    Suspend,
    TerminalTitle,
    Animations,
    FileContext,
    DiffWrap,
    PasteSummary,
    LoadOlder,
    RetryHistory,
    ProjectMembers,
    ProjectSettings,
    NextMessage,
    PreviousMessage,
    NextUser,
    PreviousUser,
    LineUp,
    LineDown,
    HalfPageUp,
    HalfPageDown,
    Chrome,
    IsolatedBrowser,
    Voice,
    Interaction,
    InteractionStop,
    InteractionResume,
    Board,
    FocusSheet,
    UnitTimeline,
    BoardToggle,
    BoardMore,
    Usage,
    GateAllowOnce,
    GateAllowSession,
    GateDeny,
    Tool(crate::tool_page::Kind),
    ComponentStates,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Always,
    Session,
    Reverted,
    SessionPalette,
    SessionSlash,
    Slash,
    Voice,
    Interaction,
    SideChat,
    Running,
    Interruptible,
    Child,
    Drafted,
    EditorSelection,
    Stashed,
    Older,
    HistoryError,
    SendRetry,
    SendRecovery,
    Project,
    ProjectComposer,
    Home,
    Gate,
    Goal,
}

struct Entry {
    command: Command,
    title: &'static str,
    category: &'static str,
    slash: &'static [&'static str],
    footer: &'static str,
    scope: Scope,
    description: Option<&'static str>,
}

const fn entry(
    command: Command,
    title: &'static str,
    category: &'static str,
    slash: &'static [&'static str],
    footer: &'static str,
    scope: Scope,
) -> Entry {
    Entry {
        command,
        title,
        category,
        slash,
        footer,
        scope,
        description: None,
    }
}

const fn described(mut entry: Entry, description: &'static str) -> Entry {
    entry.description = Some(description);
    entry
}

const ENTRIES: &[Entry] = &[
    entry(
        Command::Files,
        "Files and artifacts",
        "Session",
        &["files", "artifacts"],
        "",
        Scope::Session,
    ),
    described(
        entry(
            Command::GateAllowOnce,
            "Allow once",
            "Gate",
            &[],
            "",
            Scope::Gate,
        ),
        "approve the pending request",
    ),
    described(
        entry(
            Command::GateAllowSession,
            "Allow for this Session",
            "Gate",
            &[],
            "",
            Scope::Gate,
        ),
        "trust it for this Session",
    ),
    described(
        entry(Command::GateDeny, "Deny", "Gate", &[], "", Scope::Gate),
        "reject the request",
    ),
    entry(
        Command::Board,
        "Board",
        "View",
        &["board"],
        "⌃x 1",
        Scope::Session,
    ),
    entry(
        Command::FocusSheet,
        "Focus Sheet",
        "View",
        &["focus"],
        "⌃x 2",
        Scope::Session,
    ),
    entry(
        Command::UnitTimeline,
        "Timeline",
        "View",
        &["units"],
        "⌃x 3",
        Scope::Session,
    ),
    entry(
        Command::BoardToggle,
        "Toggle Board and Focus Sheet",
        "View",
        &[],
        "⌃x f",
        Scope::Session,
    ),
    entry(
        Command::BoardMore,
        "More: unit cards on Board and Timeline",
        "View",
        &[],
        "shift+f4",
        Scope::Session,
    ),
    entry(
        Command::RetrySend,
        "Retry send",
        "Session",
        &[],
        "",
        Scope::SendRetry,
    ),
    entry(
        Command::DiscardSend,
        "Discard previous submission recovery",
        "Session",
        &[],
        "",
        Scope::SendRecovery,
    ),
    entry(
        Command::Sessions,
        "Switch session",
        "Session",
        &["sessions", "resume", "continue"],
        "⌃x l",
        Scope::Always,
    ),
    entry(
        Command::Projects,
        "Projects",
        "Session",
        &["projects"],
        "",
        Scope::Always,
    ),
    entry(
        Command::New,
        "New session",
        "Session",
        &["new", "clear"],
        "⌃x n",
        Scope::Always,
    ),
    entry(
        Command::Meetings,
        "Meetings",
        "Session",
        &["meetings", "meeting"],
        "",
        Scope::Always,
    ),
    entry(
        Command::Workspaces,
        "Manage workspaces",
        "Session",
        &["workspaces"],
        "",
        Scope::Always,
    ),
    entry(
        Command::Models,
        "Switch model",
        "Agent",
        &["models", "mo"],
        "⌃x m",
        Scope::Always,
    ),
    described(
        entry(
            Command::ModelCycle,
            "Model cycle",
            "Agent",
            &[],
            "f11",
            Scope::Always,
        ),
        "Next recently used model",
    ),
    described(
        entry(
            Command::ModelCycleReverse,
            "Model cycle reverse",
            "Agent",
            &[],
            "shift+f2",
            Scope::Always,
        ),
        "Previous recently used model",
    ),
    described(
        entry(
            Command::FavoriteCycle,
            "Favorite cycle",
            "Agent",
            &[],
            "",
            Scope::Always,
        ),
        "Next favorite model",
    ),
    described(
        entry(
            Command::FavoriteCycleReverse,
            "Favorite cycle reverse",
            "Agent",
            &[],
            "",
            Scope::Always,
        ),
        "Previous favorite model",
    ),
    entry(
        Command::Agents,
        "Switch agent",
        "Agent",
        &["agents"],
        "⌃x a",
        Scope::Always,
    ),
    entry(
        Command::Mcp,
        "MCP servers",
        "Agent",
        &["mcps"],
        "",
        Scope::Always,
    ),
    described(
        entry(
            Command::AgentCycle,
            "Agent cycle",
            "Agent",
            &[],
            "tab",
            Scope::Always,
        ),
        "Next agent",
    ),
    entry(
        Command::VariantCycle,
        "Variant cycle",
        "Agent",
        &[],
        "⌃t",
        Scope::Always,
    ),
    described(
        entry(
            Command::AgentCycleReverse,
            "Agent cycle reverse",
            "Agent",
            &[],
            "",
            Scope::Always,
        ),
        "Previous agent",
    ),
    entry(
        Command::Connect,
        "Connect integration",
        "Integration",
        &["connect"],
        "",
        Scope::Always,
    ),
    entry(
        Command::RefreshProviders,
        "Refresh models and providers",
        "Integration",
        &[],
        "",
        Scope::Always,
    ),
    entry(
        Command::Variants,
        "Switch model variant",
        "Agent",
        &["variants"],
        "",
        Scope::Always,
    ),
    entry(
        Command::Settings,
        "Open settings",
        "System",
        &["settings"],
        "",
        Scope::Always,
    ),
    described(
        entry(
            Command::Telemetry,
            "Telemetry: off",
            "System",
            &[],
            "",
            Scope::Always,
        ),
        "Toggle telemetry on this machine",
    ),
    described(
        entry(
            Command::Overview,
            "System overview",
            "System",
            &["system", "overview"],
            "",
            Scope::Slash,
        ),
        "Connection, host, round trip and every management page",
    ),
    described(
        entry(
            Command::Machines,
            "Machine manager",
            "System",
            &["machines"],
            "",
            Scope::Slash,
        ),
        "This machine, sign in and pairing",
    ),
    entry(
        Command::Status,
        "View status",
        "System",
        &["status", "monitor"],
        "⌃x s",
        Scope::Always,
    ),
    described(
        entry(
            Command::Plugins,
            "Plugins",
            "System",
            &["plugins"],
            "",
            Scope::Always,
        ),
        "Inspect installed plugins and supplied tools (read-only)",
    ),
    described(
        entry(
            Command::ComponentStates,
            "Component states",
            "System",
            &["components"],
            "",
            Scope::Slash,
        ),
        "Buttons, inputs, loading states and overlays",
    ),
    entry(
        Command::Pair,
        "Pair device",
        "System",
        &["pair"],
        "",
        Scope::Always,
    ),
    entry(
        Command::Debug,
        "View debug info",
        "System",
        &["debug"],
        "",
        Scope::Always,
    ),
    entry(
        Command::Themes,
        "Switch theme",
        "System",
        &["themes"],
        "⌃x t",
        Scope::Always,
    ),
    described(
        entry(
            Command::ThemeMode,
            "Switch to light mode",
            "System",
            &[],
            "",
            Scope::Always,
        ),
        "Toggle between dark and light",
    ),
    described(
        entry(
            Command::ThemeLock,
            "Lock theme mode",
            "System",
            &[],
            "",
            Scope::Always,
        ),
        "Keep the current mode instead of following the terminal theme",
    ),
    entry(
        Command::Help,
        "Help",
        "System",
        &["help"],
        "⌃x ?",
        Scope::Always,
    ),
    entry(
        Command::Commands,
        "Commands",
        "System",
        &["commands"],
        "",
        Scope::Always,
    ),
    described(
        entry(
            Command::Docs,
            "Open documentation",
            "System",
            &["docs"],
            "",
            Scope::Always,
        ),
        "Open the YCoding documentation in your browser",
    ),
    entry(
        Command::Update,
        "Check for updates",
        "System",
        &["update"],
        "",
        Scope::Always,
    ),
    entry(
        Command::Exit,
        "Exit the app",
        "System",
        &["exit", "quit", "q"],
        "⌃c, ⌃d",
        Scope::Always,
    ),
    described(
        entry(
            Command::Suspend,
            "Suspend terminal",
            "System",
            &[],
            "",
            Scope::Always,
        ),
        "Send YCoding to the background",
    ),
    described(
        entry(
            Command::TerminalTitle,
            "Disable terminal title",
            "System",
            &[],
            "",
            Scope::Always,
        ),
        "Toggle terminal title updates",
    ),
    described(
        entry(
            Command::Animations,
            "Disable animations",
            "System",
            &[],
            "",
            Scope::Always,
        ),
        "Toggle interface animations",
    ),
    described(
        entry(
            Command::FileContext,
            "Disable file context",
            "System",
            &[],
            "",
            Scope::Always,
        ),
        "Toggle editor file context in prompts",
    ),
    described(
        entry(
            Command::DiffWrap,
            "Disable diff wrapping",
            "System",
            &[],
            "",
            Scope::Always,
        ),
        "Toggle diff line wrapping",
    ),
    described(
        entry(
            Command::PasteSummary,
            "Disable paste summary",
            "System",
            &[],
            "",
            Scope::Always,
        ),
        "Toggle compact summaries of pasted text",
    ),
    entry(
        Command::Refresh,
        "Refresh interaction status",
        "Session",
        &[],
        "",
        Scope::Session,
    ),
    entry(
        Command::LoadOlder,
        "Load older history",
        "Session",
        &[],
        "",
        Scope::Older,
    ),
    entry(
        Command::RetryHistory,
        "Retry history",
        "Session",
        &[],
        "",
        Scope::HistoryError,
    ),
    described(
        entry(
            Command::FirstMessage,
            "First message",
            "Session",
            &[],
            "",
            Scope::Session,
        ),
        "Scroll to the start of the transcript",
    ),
    described(
        entry(
            Command::LastMessage,
            "Last message",
            "Session",
            &[],
            "",
            Scope::Session,
        ),
        "Scroll to the end of the transcript",
    ),
    entry(
        Command::ProjectMembers,
        "Project members",
        "Projects",
        &[],
        "",
        Scope::ProjectComposer,
    ),
    entry(
        Command::ProjectSettings,
        "Project settings",
        "Projects",
        &["project-settings"],
        "",
        Scope::Project,
    ),
    entry(
        Command::Find,
        "Find in active history",
        "Session",
        &[],
        "",
        Scope::Session,
    ),
    entry(
        Command::Share,
        "Share session",
        "Session",
        &["share"],
        "",
        Scope::Session,
    ),
    entry(
        Command::Rename,
        "Rename session",
        "Session",
        &["rename"],
        "⌃r",
        Scope::Session,
    ),
    entry(
        Command::Timeline,
        "Jump to message",
        "Session",
        &["timeline"],
        "⌃x g",
        Scope::Session,
    ),
    entry(
        Command::SessionSkills,
        "Session skills",
        "Session",
        &[],
        "",
        Scope::Session,
    ),
    entry(
        Command::Fork,
        "Fork session",
        "Session",
        &["fork"],
        "",
        Scope::Session,
    ),
    entry(
        Command::Daybreak,
        "Daybreak: off (cycle off→blue→red, /daybreak blue|red|off)",
        "Session",
        &["daybreak"],
        "",
        Scope::Session,
    ),
    entry(
        Command::GoalToggle,
        "Goal: off (toggle on)",
        "Autonomy",
        &[],
        "",
        Scope::Session,
    ),
    described(
        entry(
            Command::Usage,
            "Usage",
            "Usage",
            &["usage"],
            "⌃x ⇧u",
            Scope::Always,
        ),
        "tokens, cost and quota",
    ),
    entry(
        Command::Compact,
        "Compact session",
        "Session",
        &["compact", "summarize"],
        "⌃x c",
        Scope::Session,
    ),
    entry(
        Command::Undo,
        "Undo previous message",
        "Session",
        &["undo"],
        "⌃x u",
        Scope::Session,
    ),
    entry(
        Command::Redo,
        "Redo",
        "Session",
        &["redo"],
        "⌃x r",
        Scope::Reverted,
    ),
    entry(
        Command::WorkspaceIndex,
        "Toggle workspace sidebar",
        "Workspace",
        &[],
        "",
        Scope::Always,
    ),
    entry(
        Command::Landscape,
        "Fold or restore landscape",
        "Workspace",
        &[],
        "",
        Scope::Always,
    ),
    entry(
        Command::LandscapeMotion,
        "Pause or resume landscapes",
        "Workspace",
        &[],
        "",
        Scope::Always,
    ),
    entry(
        Command::Sidebar,
        "Hide sidebar",
        "Session",
        &[],
        "⌃x b",
        Scope::Session,
    ),
    entry(
        Command::Thinking,
        "Collapse thinking",
        "Session",
        &["thinking", "toggle-thinking"],
        "",
        Scope::Session,
    ),
    entry(
        Command::Scrollbar,
        "Toggle session scrollbar",
        "Session",
        &[],
        "",
        Scope::Session,
    ),
    entry(
        Command::Grouping,
        "Show tool calls individually",
        "Session",
        &[],
        "",
        Scope::Session,
    ),
    entry(
        Command::LastUser,
        "Jump to last user message",
        "Session",
        &[],
        "",
        Scope::Session,
    ),
    entry(
        Command::ReturnPosition,
        "Return to reading position",
        "Session",
        &[],
        "⌃x .",
        Scope::Session,
    ),
    entry(
        Command::CopyLast,
        "Copy last assistant message",
        "Session",
        &[],
        "⌃x o",
        Scope::Session,
    ),
    entry(
        Command::Copy,
        "Copy session transcript",
        "Session",
        &["copy"],
        "",
        Scope::Session,
    ),
    entry(
        Command::Export,
        "Export session transcript",
        "Session",
        &["export"],
        "⌃x x",
        Scope::Session,
    ),
    entry(
        Command::ExportAttachment,
        "Export attachment",
        "Session",
        &[],
        "",
        Scope::SessionPalette,
    ),
    entry(
        Command::Terminals,
        "Inspect Session terminal",
        "Session",
        &[],
        "",
        Scope::Session,
    ),
    entry(
        Command::Interrupt,
        "Interrupt session",
        "Session",
        &[],
        "",
        Scope::Interruptible,
    ),
    entry(
        Command::Steer,
        "Send and steer now",
        "Prompt",
        &[],
        "",
        Scope::Running,
    ),
    entry(
        Command::Background,
        "Background blocking tools",
        "Session",
        &[],
        "",
        Scope::Running,
    ),
    entry(
        Command::Subagents,
        "Toggle subagent picker",
        "Session",
        &[],
        "↓, ⌃x ↓",
        Scope::Session,
    ),
    entry(
        Command::Swarm,
        "Swarm",
        "Session",
        &["swarm", "team"],
        "⌃x w",
        Scope::Session,
    ),
    entry(
        Command::Parent,
        "Go to parent session",
        "Session",
        &[],
        "",
        Scope::Child,
    ),
    entry(
        Command::NextChild,
        "Next subagent",
        "Session",
        &[],
        "",
        Scope::Child,
    ),
    entry(
        Command::PreviousChild,
        "Previous subagent",
        "Session",
        &[],
        "",
        Scope::Child,
    ),
    entry(
        Command::Editor,
        "Open editor",
        "Session",
        &["editor"],
        "⌃x e",
        Scope::Always,
    ),
    entry(
        Command::Btw,
        "Open BTW side chat",
        "Session",
        &["btw"],
        "",
        Scope::SessionPalette,
    ),
    entry(
        Command::Suggest,
        "Suggest next message",
        "Session",
        &["suggest"],
        "",
        Scope::SessionPalette,
    ),
    described(
        entry(
            Command::Prompt,
            "Generate prompt",
            "Session",
            &["prompt"],
            "",
            Scope::Always,
        ),
        "Draft a prompt from a rough intent",
    ),
    entry(
        Command::BtwSend,
        "Send to main chat",
        "Session",
        &["btw-send"],
        "",
        Scope::SideChat,
    ),
    entry(
        Command::Cd,
        "Change working directory",
        "Session",
        &["cd"],
        "",
        Scope::SessionSlash,
    ),
    entry(
        Command::Team,
        "Team & shells",
        "Session",
        &["team-shells"],
        "",
        Scope::Session,
    ),
    entry(
        Command::RecordedHistory,
        "Recorded session history calls",
        "Session",
        &["history-calls"],
        "",
        Scope::Session,
    ),
    entry(
        Command::Running,
        "Running tasks",
        "Session",
        &["running"],
        "",
        Scope::Session,
    ),
    entry(
        Command::Processes,
        "Team and processes",
        "Session",
        &["processes"],
        "",
        Scope::Session,
    ),
    entry(
        Command::Shells,
        "Shell output",
        "Session",
        &["shells"],
        "",
        Scope::Session,
    ),
    entry(
        Command::Changes,
        "Captured changes",
        "Session",
        &[],
        "",
        Scope::Session,
    ),
    entry(
        Command::RetryChanges,
        "Retry captured changes",
        "Session",
        &[],
        "",
        Scope::Session,
    ),
    entry(
        Command::Pending,
        "Pending prompts",
        "Session",
        &["pending", "queue"],
        "⌃x shift+q",
        Scope::Session,
    ),
    entry(
        Command::Reviews,
        "Pending decisions",
        "Session",
        &[],
        "⌃x r",
        Scope::Session,
    ),
    described(
        entry(
            Command::DecisionHistory,
            "Decision history",
            "Session",
            &["decision-history"],
            "",
            Scope::Session,
        ),
        "Inspect immutable decision outcomes, sources, timestamps and scope",
    ),
    entry(
        Command::Approval,
        "Autonomous",
        "Autonomy",
        &[],
        "",
        Scope::Session,
    ),
    entry(
        Command::GoalSet,
        "Set autonomous goal",
        "Autonomy",
        &["goal"],
        "",
        Scope::Always,
    ),
    entry(
        Command::GoalStop,
        "Stop autonomous goal",
        "Autonomy",
        &[],
        "",
        Scope::Goal,
    ),
    entry(
        Command::ApprovalManual,
        "Set approval mode to Always Ask",
        "Autonomy",
        &["always-ask"],
        "",
        Scope::Always,
    ),
    entry(
        Command::ApprovalApproveForMe,
        "Set approval mode to Approve for me",
        "Autonomy",
        &["approve-for-me"],
        "",
        Scope::Always,
    ),
    entry(
        Command::ApprovalAuto,
        "Set approval mode to Auto",
        "Autonomy",
        &["auto"],
        "",
        Scope::Always,
    ),
    entry(
        Command::Defer,
        "Toggle deferred reviews",
        "Autonomy",
        &["defer"],
        "",
        Scope::Always,
    ),
    entry(
        Command::Sandbox,
        "Toggle execution sandbox",
        "Autonomy",
        &["sandbox"],
        "",
        Scope::Always,
    ),
    entry(
        Command::Daybreak,
        "Daybreak: off (cycle off→blue→red, /daybreak blue|red|off)",
        "Session",
        &["daybreak"],
        "",
        Scope::Home,
    ),
    described(
        entry(
            Command::Move,
            "Move session",
            "Session",
            &["move"],
            "",
            Scope::Always,
        ),
        "Move to another project dir",
    ),
    entry(
        Command::Chrome,
        "Connect Chrome",
        "Session",
        &[],
        "",
        Scope::Always,
    ),
    entry(
        Command::IsolatedBrowser,
        "Isolated browser",
        "Session",
        &[],
        "",
        Scope::SessionPalette,
    ),
    entry(
        Command::Voice,
        "Voice conversation",
        "Session",
        &["voice"],
        "",
        Scope::Voice,
    ),
    entry(
        Command::InteractionStop,
        "Stop control",
        "Session",
        &[],
        "",
        Scope::Interaction,
    ),
    entry(
        Command::InteractionResume,
        "Resume control",
        "Session",
        &[],
        "",
        Scope::Interaction,
    ),
    entry(
        Command::Interaction,
        "Live control",
        "Session",
        &["live"],
        "",
        Scope::Interaction,
    ),
    entry(
        Command::Context,
        "Open context breakdown",
        "Session",
        &["context"],
        "",
        Scope::SessionPalette,
    ),
    entry(
        Command::SessionMemory,
        "Session memory",
        "Session",
        &[],
        "",
        Scope::SessionPalette,
    ),
    entry(
        Command::Skills,
        "Skills",
        "Prompt",
        &["skills"],
        "",
        Scope::Always,
    ),
    entry(
        Command::Diff,
        "Open diff viewer",
        "VCS",
        &["diff"],
        "",
        Scope::Always,
    ),
    entry(
        Command::Scrap,
        "Open scrap screen",
        "Debug",
        &["scrap"],
        "",
        Scope::Always,
    ),
    entry(
        Command::Dots,
        "Dots connection",
        "Services",
        &["dots"],
        "",
        Scope::Always,
    ),
    entry(
        Command::DotThreads,
        "Dot threads",
        "Dots",
        &["dot-threads", "dots-threads", "dot"],
        "⌃x k",
        Scope::Always,
    ),
    entry(
        Command::KeepAwake,
        "Keep machine awake",
        "Machine",
        &["keep-awake"],
        "",
        Scope::Always,
    ),
    entry(
        Command::RemoteToggle,
        "Remote connection",
        "Remote",
        &[],
        "",
        Scope::Always,
    ),
    entry(
        Command::MeetingDefaults,
        "Meeting defaults",
        "Setup",
        &[],
        "",
        Scope::Always,
    ),
    entry(
        Command::MachinePairing,
        "Machine & pairing",
        "Setup",
        &[],
        "",
        Scope::Always,
    ),
    entry(
        Command::Privacy,
        "Privacy & permissions",
        "Setup",
        &[],
        "",
        Scope::Always,
    ),
    entry(
        Command::StartSource,
        "Start YCoding",
        "Setup",
        &[],
        "",
        Scope::Always,
    ),
    entry(
        Command::ComposerExample,
        "Composer states (example)",
        "System",
        &["composer-states"],
        "",
        Scope::Always,
    ),
    entry(
        Command::MotionExample,
        "Motion & typography (example)",
        "System",
        &["motion"],
        "",
        Scope::Always,
    ),
    entry(
        Command::Stash,
        "Stash prompt",
        "Prompt",
        &[],
        "",
        Scope::Drafted,
    ),
    entry(
        Command::StashPop,
        "Stash pop",
        "Prompt",
        &[],
        "",
        Scope::Stashed,
    ),
    entry(
        Command::ClearEditorSelection,
        "Remove editor context",
        "Prompt",
        &[],
        "",
        Scope::EditorSelection,
    ),
    entry(
        Command::StashList,
        "Stash list",
        "Prompt",
        &[],
        "",
        Scope::Stashed,
    ),
    entry(
        Command::Tool(crate::tool_page::Kind::Attach),
        "Attach",
        "Pages",
        &["attach"],
        "",
        Scope::Session,
    ),
    entry(
        Command::Tool(crate::tool_page::Kind::More),
        "More tools",
        "Pages",
        &["more"],
        "",
        Scope::Session,
    ),
    entry(
        Command::Tool(crate::tool_page::Kind::Location),
        "New chat location",
        "Pages",
        &["location"],
        "",
        Scope::Session,
    ),
    entry(
        Command::Tool(crate::tool_page::Kind::Manage),
        "Manage session",
        "Pages",
        &["manage"],
        "",
        Scope::Session,
    ),
    entry(
        Command::Tool(crate::tool_page::Kind::VoiceMenu),
        "Voice controls",
        "Pages",
        &["voice-controls"],
        "",
        Scope::Session,
    ),
    entry(
        Command::Tool(crate::tool_page::Kind::MeetingMenu),
        "Meeting controls",
        "Pages",
        &["meeting-controls"],
        "",
        Scope::Session,
    ),
    entry(
        Command::Tool(crate::tool_page::Kind::Profile),
        "Profile & effort",
        "Pages",
        &["profile"],
        "",
        Scope::Session,
    ),
    entry(
        Command::Tool(crate::tool_page::Kind::ToolDetails),
        "Tool details",
        "Pages",
        &["tool-details"],
        "",
        Scope::Session,
    ),
    entry(
        Command::Tool(crate::tool_page::Kind::Recall),
        "Cue & Recall",
        "Pages",
        &["cue-recall"],
        "",
        Scope::Session,
    ),
];

/// The request action a Gate command settles.
pub(crate) fn gate_label(command: Command) -> Option<&'static str> {
    match command {
        Command::GateAllowOnce => Some("Allow once"),
        Command::GateAllowSession => Some("Allow for this Session"),
        Command::GateDeny => Some("Deny"),
        _ => None,
    }
}

/// The oldest pending request with a gate action: the one the Gate section settles.
pub(crate) fn pending_gate(app: &App) -> Option<(crate::decision::Identity, Vec<&'static str>)> {
    app.decisions_by_arrival().into_iter().find_map(|request| {
        if !app.gate_ready(request) {
            return None;
        }
        let actions = request
            .actions
            .iter()
            .copied()
            .filter(|action| {
                crate::sheet::GATE_BINDINGS
                    .iter()
                    .any(|(label, _)| label == action)
            })
            .collect::<Vec<_>>();
        (!actions.is_empty()).then(|| (request.identity.clone(), actions))
    })
}

pub(crate) fn route_enabled(app: &App, command: Command) -> bool {
    match command {
        Command::Update => !matches!(app.updates, crate::updates::Updates::Unavailable),
        Command::Scrap => app.settings.builtin_enabled("ycoding.scrap"),
        Command::Diff => app.settings.builtin_enabled("diff-viewer"),
        Command::Interaction => app.id.is_some(),
        Command::InteractionStop => crate::interaction::can_stop(app),
        Command::InteractionResume => crate::interaction::can_resume(app),
        _ => true,
    }
}

fn available(app: &App) -> impl Iterator<Item = &'static Entry> {
    let session = app.id.is_some();
    let reverted = session && crate::actions::reverted(app);
    let side = session && crate::drafting::side_chat(app);
    let interruptible = app.interruptible();
    let running = session && app.transcript.running;
    let child = session && !side && wire::field(&app.transcript.info, "parentID").is_some();
    let drafted = !app.draft.text().is_empty();
    let stashed = crate::navigate::stashed(app);
    let older = session && app.transcript.before.is_some();
    let failed = session && crate::browse::failed(app);
    let retry = session && app.can_retry_send();
    let recover = session && app.has_send_recovery();
    let project = session && crate::browse::owned(app);
    let returnable = crate::navigate::can_return(app);
    ENTRIES.iter().filter(move |entry| match entry.scope {
        _ if entry.command == Command::ReturnPosition => returnable,
        Scope::Always | Scope::Interaction => route_enabled(app, entry.command),
        Scope::Voice => app.dot_thread.is_none(),
        Scope::Older => older,
        Scope::HistoryError => failed,
        Scope::SendRetry => retry,
        Scope::SendRecovery => recover,
        Scope::Project => project,
        Scope::ProjectComposer => project && !side,
        Scope::Session | Scope::SessionPalette => session,
        Scope::Reverted => reverted,
        Scope::SessionSlash | Scope::Slash => false,
        Scope::SideChat => side,
        Scope::Running => running,
        Scope::Interruptible => interruptible,
        Scope::Child => child,
        Scope::Drafted => drafted,
        Scope::EditorSelection => app.can_clear_editor_selection(),
        Scope::Stashed => stashed,
        Scope::Goal => crate::actions::stoppable_goal(app),
        Scope::Gate => gate_label(entry.command).is_some_and(|label| {
            pending_gate(app).is_some_and(|(_, actions)| actions.contains(&label))
        }),
        Scope::Home => !session,
    })
}

fn slashable(app: &App) -> impl Iterator<Item = &'static Entry> {
    let session = app.id.is_some();
    let reverted = session && crate::actions::reverted(app);
    let side = session && crate::drafting::side_chat(app);
    let project = session && crate::browse::owned(app);
    ENTRIES.iter().filter(move |entry| match entry.scope {
        _ if entry.command == Command::Cd => true,
        Scope::Always | Scope::SessionPalette => route_enabled(app, entry.command),
        Scope::Slash => true,
        Scope::Voice => app.dot_thread.is_none(),
        Scope::Interaction => {
            entry.command == Command::Interaction && route_enabled(app, entry.command)
        }
        Scope::Project => project,
        Scope::Session | Scope::SessionSlash => session,
        Scope::Reverted => reverted,
        Scope::SideChat => side,
        Scope::Home => !session,
        Scope::Running
        | Scope::Interruptible
        | Scope::Child
        | Scope::Drafted
        | Scope::EditorSelection
        | Scope::Stashed
        | Scope::Goal
        | Scope::Older
        | Scope::HistoryError
        | Scope::SendRetry
        | Scope::SendRecovery
        | Scope::ProjectComposer
        | Scope::Gate => false,
    })
}

/// The palette's leading groups in their reading order; every other group follows in catalog order.
const LEADING: [&str; 5] = ["Gate", "View", "Session", "Autonomy", "Usage"];

pub(crate) fn options(app: &App) -> (Vec<SelectOption>, Vec<Command>) {
    let mut entries = available(app)
        .filter(|entry| crate::history::listed(app, entry.command))
        .filter(|entry| crate::system::listed(app, entry.command))
        .collect::<Vec<_>>();
    entries.sort_by_key(|entry| {
        LEADING
            .iter()
            .position(|category| *category == entry.category)
            .unwrap_or(LEADING.len())
    });
    if app.id.is_none() {
        let (prompt, rest) = entries
            .into_iter()
            .partition::<Vec<_>, _>(|entry| entry.category == "Prompt");
        let at = rest
            .iter()
            .position(|entry| entry.category == "Services")
            .unwrap_or(rest.len());
        entries = [&rest[..at], &prompt[..], &rest[at..]].concat();
    }
    let mut options: Vec<_> = entries
        .iter()
        .map(|entry| SelectOption {
            title: if entry.command == Command::Update
                && let crate::updates::Updates::Available(version) = &app.updates
            {
                format!("Update YCoding to v{version}")
            } else if entry.command == Command::Sidebar && !crate::rail::visible(app) {
                "Show sidebar".into()
            } else if let Some(title) = crate::actions::title(app, entry.command)
                .or_else(|| crate::history::title(app, entry.command))
            {
                title
            } else if let Some(title) = crate::navigate::title(app, entry.command) {
                title
            } else if let Some(title) = crate::system::title(app, entry.command) {
                title
            } else {
                entry.title.into()
            },
            description: entry.description.map(str::to_owned),
            category: entry.category.into(),
            keywords: entry
                .slash
                .iter()
                .map(|name| format!("/{name}"))
                .collect::<Vec<_>>()
                .join(" "),
            footer: footer(app, entry),
            current: false,
        })
        .collect();
    let mut commands: Vec<_> = entries.iter().map(|entry| entry.command).collect();
    for (package, manifest) in app.frontend_manifests().iter().enumerate() {
        for (index, route) in manifest.routes.iter().enumerate() {
            options.push(SelectOption {
                title: route.title.clone(),
                description: Some(format!("Extension {}", manifest.id)),
                category: "Extensions".into(),
                keywords: format!("{} {}", manifest.id, route.name),
                footer: String::new(),
                current: false,
            });
            commands.push(Command::FrontendRoute(package, index));
        }
    }
    (options, commands)
}

fn footer(app: &App, entry: &Entry) -> String {
    let shown = crate::keymap::footer(app, entry.command, entry.footer);
    match entry.command {
        Command::KeepAwake => crate::services::palette_status(app),
        Command::RemoteToggle => crate::services::remote_palette_status(app),
        Command::Projects if app.id.is_none() => String::new(),
        Command::Help
            if shown == app.keymap.led("⌃x ?")
                || shown == format!("f1, {}", app.keymap.led("⌃x ?")) =>
        {
            String::new()
        }
        Command::GateAllowOnce | Command::GateAllowSession | Command::GateDeny => {
            crate::sheet::GATE_BINDINGS
                .iter()
                .find(|(label, _)| Some(*label) == gate_label(entry.command))
                .and_then(|(_, binding)| crate::atelier::key_label(app, binding))
                .unwrap_or_default()
        }
        _ => shown,
    }
}

pub(crate) fn slash(app: &App, name: &str) -> Option<Command> {
    let name = name.to_lowercase();
    slashable(app)
        .find(|entry| entry.slash.contains(&name.as_str()))
        .map(|entry| entry.command)
}

pub(crate) fn slash_entries(app: &App) -> Vec<(Command, &'static str, &'static [&'static str])> {
    slashable(app)
        .filter(|entry| !entry.slash.is_empty())
        .map(|entry| {
            (
                entry.command,
                if entry.command == Command::Sandbox && app.id.is_some() {
                    "Toggle execution · Master: /sandbox members full_access|sandboxed"
                } else {
                    entry.description.unwrap_or(entry.title)
                },
                entry.slash,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        launch::Selection,
        session::Modal,
        terminal::Key,
        testing::{compare, encode, fixture},
    };
    use serde_json::json;
    use ycoding_client::Location;

    fn home() -> App {
        let mut app = App::new(
            Location {
                directory: "/tmp/ycoding/palette-keyboard".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.online = true;
        app.fresh = true;
        app.services.keep_awake = Some(json!({"state": "off"}));
        app
    }

    fn shown(app: &App) -> Vec<[String; 5]> {
        let (options, _) = options(app);
        let view = crate::dialog::View::new(&options, "");
        view.order
            .iter()
            .map(|&index| &options[index])
            .map(|option| {
                [
                    option.category.clone(),
                    option.title.clone(),
                    option.description.clone().unwrap_or_default(),
                    option.footer.clone(),
                    option.keywords.clone(),
                ]
            })
            .collect()
    }

    #[test]
    fn transcript_has_no_fold_command() {
        let mut app = home();
        app.id = Some("ses_transcript".into());
        assert!(matches!(slash(&app, "focus"), Some(Command::FocusSheet)));
        assert!(slash(&app, "details").is_none());
        assert!(shown(&app).iter().all(|row| row[1] != "Toggle details"));
    }

    #[test]
    fn management_pages_open_by_slash_command_without_a_session() {
        let app = home();
        assert_eq!(slash(&app, "system"), Some(Command::Overview));
        assert_eq!(slash(&app, "machines"), Some(Command::Machines));
    }

    #[test]
    fn home_palette_rows_follow_the_bun_catalog() {
        let bun = fixture("palette-catalog-home.tsv")
            .lines()
            .map(|line| {
                let mut cells = line.split('\t').map(str::to_owned).collect::<Vec<_>>();
                assert!(
                    matches!(cells.len(), 4 | 5),
                    "invalid catalog row: {line:?}"
                );
                if cells.len() == 4 {
                    cells.push(String::new());
                }
                cells
            })
            .collect::<Vec<_>>();
        let app = home();
        let rows = shown(&app);
        let listed = |row: &[String; 5]| {
            bun.iter()
                .position(|cells| cells.as_slice() == row.as_slice())
        };
        let added = rows
            .iter()
            .filter(|row| listed(row).is_none())
            .map(|row| row.each_ref().map(String::as_str))
            .collect::<Vec<_>>();
        assert_eq!(added.len(), 5);
        assert_eq!([added[0][4], added[1][4]], ["/composer-states", "/motion"]);
        assert_eq!(
            &added[2..],
            &[
                [
                    "Workspace",
                    "Return to Chat with sidebar",
                    "",
                    "b, shift+b",
                    ""
                ],
                ["Workspace", "Fold landscape", "", "l, shift+l", ""],
                ["Workspace", "Pause landscapes", "", "m, shift+m", ""],
            ]
        );
        let at = rows.iter().filter_map(listed).collect::<Vec<_>>();
        assert!(at.windows(2).all(|pair| pair[0] < pair[1]), "{rows:#?}");
        let session = |rows: Vec<Vec<String>>| {
            rows.into_iter()
                .filter(|cells| cells[0] == "Session")
                .collect::<Vec<_>>()
        };
        assert_eq!(
            session(rows.iter().map(|row| row.to_vec()).collect()),
            session(bun.clone())
        );
        let (_, commands) = options(&app);
        assert!(commands.contains(&Command::Chrome));
        for command in [
            Command::WorkspaceIndex,
            Command::Landscape,
            Command::LandscapeMotion,
        ] {
            assert_eq!(commands.iter().filter(|&&item| item == command).count(), 1);
        }
        assert_eq!(slash(&app, "daybreak"), Some(Command::Daybreak));
        let mut folded = home();
        folded.apply_settings(crate::settings::Settings::with(json!({
            "landscape": {"home":false, "sidebar":false, "index":false, "motion":false}
        })));
        let workspace = |app: &App| {
            shown(app)
                .into_iter()
                .filter(|row| row[0] == "Workspace")
                .map(|row| row[1].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            workspace(&folded),
            [
                "Return to Chat with sidebar",
                "Show landscape",
                "Resume landscapes"
            ]
        );
        folded.id = Some("ses_palette_keyboard".into());
        assert_eq!(
            workspace(&folded),
            [
                "Expand workspace sidebar",
                "Show landscape",
                "Resume landscapes"
            ]
        );
        let mut session = home();
        session.id = Some("ses_palette_keyboard".into());
        assert_eq!(
            workspace(&session),
            [
                "Collapse workspace sidebar",
                "Fold landscape",
                "Pause landscapes"
            ]
        );
        let titles = shown(&session)
            .into_iter()
            .map(|row| row[1].clone())
            .collect::<Vec<_>>();
        let position = |title: &str| titles.iter().position(|item| item.starts_with(title));
        assert_eq!(
            titles
                .iter()
                .filter(|title| title.starts_with("Daybreak:"))
                .count(),
            1
        );
        assert_eq!(
            position("Daybreak:").map(|at| &titles[at - 1]),
            Some(&"Fork session".to_owned())
        );
        assert!(position("Connect Chrome") > position("Move session"));
        assert!(position("Isolated browser") > position("Connect Chrome"));
        assert!(position("Open context breakdown") > position("Isolated browser"));
        assert!(position("Pending decisions").is_some());
    }

    #[test]
    fn home_palette_cells_match_the_bun_oracle() {
        let failures = [(110, 50)]
            .into_iter()
            .filter_map(|size| {
                let mut app = home();
                app.press(Key::Ctrl('x'), size);
                app.press(Key::Char('/'), size);
                assert!(matches!(app.modal, Modal::Commands(_)));
                let frame = crate::view::frame(&app, size);
                let name = format!("palette-home-{}x{}", size.0, size.1);
                compare(
                    &name,
                    &crate::testing::selection_fixture(&format!("{name}.panel"))
                        .replace("1 / 62   esc", "1 / 65   esc"),
                    &encode(&frame, crate::dialog::palette_geometry(size)),
                )
            })
            .collect::<Vec<_>>();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn voice_conversation_opens_from_palette_and_slash_without_starting() {
        for size in [(110, 50), (80, 24)] {
            let screen = |app: &App| {
                crate::view::frame(app, size)
                    .lines
                    .iter()
                    .map(|line| line.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let mut app = home();
            assert_eq!(slash(&app, "voice"), Some(Command::Voice));
            assert!(route_enabled(&app, Command::Voice));
            assert!(options(&app).1.contains(&Command::Voice));
            app.dot_thread = Some(crate::dot_thread::State::new(
                crate::switcher::DotThreadSummary {
                    thread_id: "dot_palette_voice".into(),
                    kind: "task".into(),
                    name: None,
                    preview: None,
                    status: Some("active".into()),
                    updated_at: None,
                },
                1,
            ));
            assert!(slash(&app, "voice").is_none());
            assert!(!options(&app).1.contains(&Command::Voice));
            app.dot_thread = None;
            app.switch("ses_palette_voice".into());
            app.fresh = true;
            assert!(slash(&app, "voice").is_some(), "missing Session /voice");
            app.draft.insert("draft β");
            app.press(Key::Ctrl('x'), size);
            app.press(Key::Char('/'), size);
            for ch in "voice conversation".chars() {
                app.press(Key::Char(ch), size);
            }
            app.press(Key::Enter, size);
            let assert_dialog = |app: &App| {
                assert!(matches!(app.modal, Modal::Voice));
                let text = screen(app);
                for expected in [
                    "Voice conversation",
                    "Shared: Voice Chat & Live Control",
                    "Start voice chat [disabled]",
                ] {
                    assert!(
                        text.contains(expected),
                        "missing {expected} at {size:?}\n{text}"
                    );
                }
                assert!(!text.contains("Voice: Connecting"));
            };
            assert_dialog(&app);
            app.press(Key::Escape, size);
            assert_eq!(app.draft.text(), "draft β");
            app.draft.clear();
            app.switch_view(crate::sheet::View::Focus);
            app.press(Key::Char('i'), size);
            for ch in "/voice".chars() {
                app.press(Key::Char(ch), size);
            }
            app.press(Key::Enter, size);
            assert_dialog(&app);
            app.press(Key::Escape, size);
            assert!(app.draft.text().is_empty());
        }
    }

    #[test]
    fn connect_chrome_opens_the_scrollable_connection_instructions() {
        let size = (80, 18);
        let mut app = home();
        app.press(Key::Ctrl('x'), size);
        app.press(Key::Char('/'), size);
        for ch in "connect chrome".chars() {
            app.press(Key::Char(ch), size);
        }
        app.press(Key::Enter, size);
        assert!(matches!(app.modal, Modal::Chrome(0)));
        let text = |app: &App| {
            crate::view::frame(app, size)
                .lines
                .iter()
                .map(|line| line.text.trim_end().to_owned())
                .collect::<Vec<_>>()
        };
        let first = text(&app);
        let title = first
            .iter()
            .position(|line| line.contains("Chrome connection"))
            .unwrap();
        assert!(first[title].ends_with("esc"));
        assert!(
            first
                .iter()
                .skip(title + 1)
                .any(|line| line.contains("In chrome://extensions"))
        );
        assert!(
            first
                .iter()
                .any(|line| line.contains("Page Up/Page Down scroll · Escape close"))
        );
        app.press(Key::PageDown, size);
        assert!(matches!(app.modal, Modal::Chrome(scroll) if scroll > 0));
        let last = text(&app);
        let instructions = first
            .iter()
            .chain(&last)
            .cloned()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(instructions.contains("automatically"));
        assert!(instructions.contains("new background tabs"));
        assert!(instructions.contains("this tab"));
        assert!(instructions.contains("Revoke routine access"));
        assert!(!instructions.contains("Advanced") && !instructions.contains("match code"));
        assert!(last.iter().any(|line| line.contains("127.0.0.1")));
        assert!(
            last.iter()
                .any(|line| line.contains("Page Up/Page Down scroll · Escape close"))
        );
        app.press(Key::PageUp, size);
        assert!(matches!(app.modal, Modal::Chrome(0)));
        app.press(Key::Escape, size);
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn new_meeting_is_removed_and_live_and_meeting_slashes_open_dialogs() {
        let mut app = home();
        assert!(slash(&app, "new-meeting").is_none());
        assert!(
            !options(&app)
                .0
                .iter()
                .any(|option| option.title == "New Meeting")
        );
        assert_eq!(slash(&app, "meetings"), Some(Command::Meetings));
        assert_eq!(slash(&app, "meeting"), Some(Command::Meetings));

        app.switch("ses_live_and_meeting".into());
        app.fresh = true;
        assert!(slash(&app, "new-meeting").is_none());
        assert_eq!(slash(&app, "live"), Some(Command::Interaction));
        assert_eq!(slash(&app, "meeting"), Some(Command::Meetings));
        assert!(options(&app).1.contains(&Command::Interaction));
    }

    #[test]
    fn pending_prompts_are_reachable_via_pending_and_queue_slashes() {
        let mut app = home();
        app.switch("ses_v3_slash".into());
        app.fresh = true;
        assert_eq!(slash(&app, "pending"), Some(Command::Pending));
        assert_eq!(slash(&app, "queue"), Some(Command::Pending));
    }

    #[test]
    fn v3_named_slash_commands_resolve_from_canonical_entries() {
        let mut app = home();
        assert_eq!(slash(&app, "commands"), Some(Command::Commands));
        assert_eq!(slash(&app, "voice"), Some(Command::Voice));
        assert_eq!(slash(&app, "projects"), Some(Command::Projects));
        assert_eq!(slash(&app, "usage"), Some(Command::Usage));
        assert_eq!(slash(&app, "meeting"), Some(Command::Meetings));
        assert_eq!(slash(&app, "settings"), Some(Command::Settings));
        assert_eq!(slash(&app, "dot-threads"), Some(Command::DotThreads));
        assert_eq!(slash(&app, "monitor"), Some(Command::Status));
        assert_eq!(slash(&app, "status"), Some(Command::Status));
        assert_eq!(slash(&app, "debug"), Some(Command::Debug));
        assert_eq!(slash(&app, "scrap"), Some(Command::Scrap));
        assert!(slash(&app, "team").is_none());
        assert!(slash(&app, "shells").is_none());

        app.dot_thread = Some(crate::dot_thread::State::new(
            crate::switcher::DotThreadSummary {
                thread_id: "dot_excluded".into(),
                kind: "task".into(),
                name: None,
                preview: None,
                status: Some("active".into()),
                updated_at: None,
            },
            1,
        ));
        assert!(slash(&app, "voice").is_none());
        assert!(!options(&app).1.contains(&Command::Voice));
        app.dot_thread = None;

        app.apply_settings(crate::settings::Settings::with(json!({
            "plugins": ["*", "-ycoding.scrap"]
        })));
        assert!(slash(&app, "scrap").is_none());

        let mut app = home();
        app.switch("ses_v3_commands".into());
        app.fresh = true;
        app.draft.insert("keep draft");
        for (name, expected) in [
            ("commands", Command::Commands),
            ("team", Command::Swarm),
            ("swarm", Command::Swarm),
            ("projects", Command::Projects),
            ("shells", Command::Shells),
            ("context", Command::Context),
            ("usage", Command::Usage),
            ("voice", Command::Voice),
            ("meeting", Command::Meetings),
            ("settings", Command::Settings),
            ("dot-threads", Command::DotThreads),
            ("monitor", Command::Status),
            ("status", Command::Status),
            ("debug", Command::Debug),
            ("scrap", Command::Scrap),
            ("pending", Command::Pending),
            ("queue", Command::Pending),
        ] {
            assert_eq!(slash(&app, name), Some(expected), "/{name}");
        }
        assert_eq!(app.draft.text(), "keep draft");

        let entries = slash_entries(&app);
        let names = |command: Command| {
            entries
                .iter()
                .find(|(entry, ..)| *entry == command)
                .map(|(_, _, names)| *names)
        };
        assert_eq!(names(Command::Commands), Some(&["commands"][..]));
        assert_eq!(names(Command::Voice), Some(&["voice"][..]));
        for (name, kind) in [
            ("voice-controls", crate::tool_page::Kind::VoiceMenu),
            ("meeting-controls", crate::tool_page::Kind::MeetingMenu),
        ] {
            let command = Command::Tool(kind);
            assert_eq!(slash(&app, name), Some(command));
            assert!(options(&app).1.contains(&command));
        }
        assert_eq!(names(Command::Swarm), Some(&["swarm", "team"][..]));
        assert_eq!(names(Command::Shells), Some(&["shells"][..]));
        assert_eq!(names(Command::Context), Some(&["context"][..]));
        assert_eq!(names(Command::Status), Some(&["status", "monitor"][..]));
        assert_eq!(names(Command::Debug), Some(&["debug"][..]));
        assert_eq!(names(Command::Scrap), Some(&["scrap"][..]));
        assert_eq!(names(Command::Pending), Some(&["pending", "queue"][..]));

        let (options, commands) = options(&app);
        let keyword = |command: Command| {
            commands
                .iter()
                .position(|entry| *entry == command)
                .map(|index| options[index].keywords.as_str())
        };
        assert_eq!(keyword(Command::Commands), Some("/commands"));
        assert_eq!(keyword(Command::Voice), Some("/voice"));
        assert_eq!(keyword(Command::Swarm), Some("/swarm /team"));
        assert_eq!(keyword(Command::Shells), Some("/shells"));
        assert_eq!(keyword(Command::Context), Some("/context"));
        assert_eq!(keyword(Command::Status), Some("/status /monitor"));
        assert_eq!(keyword(Command::Debug), Some("/debug"));
        assert_eq!(keyword(Command::Scrap), Some("/scrap"));
        assert_eq!(keyword(Command::Pending), Some("/pending /queue"));
    }

    #[test]
    fn plugins_slash_and_palette_entry_is_discoverable() {
        let mut app = home();
        assert!(slash(&app, "plugins").is_some());
        let (items, _) = options(&app);
        assert!(items.iter().any(|item| item.keywords.contains("/plugins")));

        app.switch("ses_plugins_slash".into());
        app.fresh = true;
        assert!(slash(&app, "plugins").is_some());
        let (items, _) = options(&app);
        let entry = items
            .iter()
            .find(|item| item.keywords.contains("/plugins"))
            .expect("Plugins command in palette");
        assert_eq!(entry.title, "Plugins");
    }

    #[test]
    fn screen_and_command_remaps_keep_their_own_shortcuts() {
        let footer_for = |app: &App| {
            let (options, commands) = options(app);
            commands
                .iter()
                .position(|entry| *entry == Command::Commands)
                .map(|index| options[index].footer.clone())
        };

        let mut app = home();
        assert_eq!(app.keymap.display("command_list"), "f2, ⌃p");

        app.keymap = crate::keymap::Keymap::new(&json!({"command_list": "ctrl+k"}));
        assert_eq!(app.keymap.display("command_list"), "⌃k");
        assert!(
            app.keymap
                .commands(false, &Key::Ctrl('k'))
                .contains(&"command_list")
        );
        assert!(
            !app.keymap
                .commands(false, &Key::Ctrl('p'))
                .contains(&"command_list")
        );

        app.keymap = crate::keymap::Keymap::new(&json!({"command_list": "none"}));
        assert_eq!(app.keymap.display("command_list"), "");
        assert!(
            !app.keymap
                .commands(false, &Key::Ctrl('p'))
                .contains(&"command_list")
        );
        assert_eq!(footer_for(&app).as_deref(), Some("⌃x /"));
        assert!(
            app.keymap
                .commands(true, &Key::Char('/'))
                .contains(&"command_search")
        );
        app.keymap = crate::keymap::Keymap::new(&json!({"command_search": "ctrl+k"}));
        assert_eq!(footer_for(&app).as_deref(), Some("⌃k"));
        assert_eq!(app.keymap.display("command_list"), "f2, ⌃p");
        assert!(
            app.keymap
                .commands(false, &Key::Ctrl('k'))
                .contains(&"command_search")
        );
        assert!(
            !app.keymap
                .commands(true, &Key::Char('/'))
                .contains(&"command_search")
        );
        app.keymap = crate::keymap::Keymap::new(&json!({"command_search": "none"}));
        assert_eq!(footer_for(&app).as_deref(), Some(""));
        assert!(
            !app.keymap
                .commands(true, &Key::Char('/'))
                .contains(&"command_search")
        );
        assert!(
            app.keymap
                .commands(false, &Key::Ctrl('p'))
                .contains(&"command_list")
        );
    }
}
