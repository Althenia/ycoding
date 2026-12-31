use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, FocusHandle, FontWeight, MouseButton, Role, Window, div, prelude::*,
    px, rgb,
};
use serde::{Deserialize, Serialize};

use super::{Action as HostAction, Desktop, Pane, Root, column, icons, motion, shell};
use crate::management;
use crate::presentation::ShellPalette;
use crate::ui::{Intent, Mode, Page, Settings};

pub(super) const TOTAL_SCREENS: usize = 135;
const REVIEW_SCHEMA_VERSION: u32 = 3;
pub(super) const SEARCH_FIELD: &str = "screen-index-search";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ScreenEntry {
    pub id: usize,
    pub group: &'static str,
    pub label: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ScreenGroup {
    pub title: &'static str,
    pub icon: icons::Icon,
    pub items: &'static [ScreenEntry],
}

pub(super) fn entry_icon(entry: &ScreenEntry) -> icons::Icon {
    use icons::Icon;
    match entry.id {
        64 | 87 => Icon::PanelsTopLeft,
        65 | 103 => Icon::UserRound,
        66 => Icon::UsersRound,
        67 | 109 | 115 => Icon::Monitor,
        68 | 70 | 128 => Icon::Radio,
        69 => Icon::Command,
        71 | 107 | 122 => Icon::MessagesSquare,
        72 | 96 => Icon::FolderOpen,
        73 => Icon::Edit,
        74 => Icon::MessageSquare,
        75 => Icon::Send,
        76 => Icon::Goal,
        77 | 129 => Icon::Gauge,
        78 => Icon::Map,
        79 => Icon::Terminal,
        80 | 105 => Icon::Layers,
        81 => Icon::FolderGit,
        82 => Icon::FolderKanban,
        83 => Icon::Briefcase,
        84 => Icon::People,
        85 => Icon::Sliders,
        86 => Icon::Grid,
        88 | 127 => Icon::ListChecks,
        89 => Icon::Help,
        90 | 126 => Icon::Lines,
        91 => Icon::Eye,
        92 | 123 => Icon::Folder,
        93 => Icon::Refresh,
        94 | 120 => Icon::Clock,
        95 | 97 => Icon::GitCompare,
        98 => Icon::Undo,
        99 => Icon::Image,
        100 | 104 | 106 => Icon::Cube,
        101 | 118 => Icon::Cpu,
        102 => Icon::CloudOff,
        108 => Icon::Globe,
        110 | 124 => Icon::Activity,
        111 => Icon::Download,
        112 => Icon::Microphone,
        113 => Icon::Languages,
        114 => Icon::EarOff,
        116 => Icon::Pointer,
        117 | 119 => Icon::Chart,
        121 => Icon::PieChart,
        125 => Icon::Bot,
        _ => GROUPS
            .iter()
            .find(|group| group.title == entry.group)
            .map_or(Icon::Grid, |group| group.icon),
    }
}

pub(super) const GROUPS: &[ScreenGroup] = &[
    ScreenGroup {
        title: "Workspace",
        icon: icons::Icon::Inspector,
        items: &[
            ScreenEntry {
                id: 1,
                group: "Workspace",
                label: "Focus & composer",
            },
            ScreenEntry {
                id: 2,
                group: "Workspace",
                label: "Board",
            },
            ScreenEntry {
                id: 3,
                group: "Workspace",
                label: "Timeline",
            },
            ScreenEntry {
                id: 4,
                group: "Workspace",
                label: "Sessions",
            },
            ScreenEntry {
                id: 5,
                group: "Workspace",
                label: "Activity",
            },
            ScreenEntry {
                id: 6,
                group: "Workspace",
                label: "Settings",
            },
        ],
    },
    ScreenGroup {
        title: "Projects & team",
        icon: icons::Icon::People,
        items: &[
            ScreenEntry {
                id: 7,
                group: "Projects & team",
                label: "Projects",
            },
            ScreenEntry {
                id: 8,
                group: "Projects & team",
                label: "Team tree",
            },
            ScreenEntry {
                id: 9,
                group: "Projects & team",
                label: "Subagents",
            },
            ScreenEntry {
                id: 10,
                group: "Projects & team",
                label: "Shells",
            },
            ScreenEntry {
                id: 11,
                group: "Projects & team",
                label: "Agent detail",
            },
            ScreenEntry {
                id: 12,
                group: "Projects & team",
                label: "Shell output",
            },
            ScreenEntry {
                id: 13,
                group: "Projects & team",
                label: "Running tasks",
            },
        ],
    },
    ScreenGroup {
        title: "Context & usage",
        icon: icons::Icon::Gauge,
        items: &[
            ScreenEntry {
                id: 14,
                group: "Context & usage",
                label: "Context window",
            },
            ScreenEntry {
                id: 15,
                group: "Context & usage",
                label: "Tool breakdown",
            },
            ScreenEntry {
                id: 16,
                group: "Context & usage",
                label: "Token usage",
            },
            ScreenEntry {
                id: 17,
                group: "Context & usage",
                label: "Spend & quotas",
            },
        ],
    },
    ScreenGroup {
        title: "Conversation",
        icon: icons::Icon::Chat,
        items: &[
            ScreenEntry {
                id: 18,
                group: "Conversation",
                label: "3D assembly",
            },
            ScreenEntry {
                id: 19,
                group: "Conversation",
                label: "Rollout sliders",
            },
            ScreenEntry {
                id: 20,
                group: "Conversation",
                label: "Artifacts",
            },
            ScreenEntry {
                id: 21,
                group: "Conversation",
                label: "Changes",
            },
            ScreenEntry {
                id: 22,
                group: "Conversation",
                label: "Review",
            },
        ],
    },
    ScreenGroup {
        title: "Meetings",
        icon: icons::Icon::Sessions,
        items: &[
            ScreenEntry {
                id: 23,
                group: "Meetings",
                label: "Meeting home",
            },
            ScreenEntry {
                id: 24,
                group: "Meetings",
                label: "Live transcript",
            },
            ScreenEntry {
                id: 25,
                group: "Meetings",
                label: "Pause & resume",
            },
            ScreenEntry {
                id: 26,
                group: "Meetings",
                label: "Ask about meeting",
            },
            ScreenEntry {
                id: 27,
                group: "Meetings",
                label: "Recap & actions",
            },
        ],
    },
    ScreenGroup {
        title: "Voice & Mac",
        icon: icons::Icon::Microphone,
        items: &[
            ScreenEntry {
                id: 28,
                group: "Voice & Mac",
                label: "Gemini Live",
            },
            ScreenEntry {
                id: 29,
                group: "Voice & Mac",
                label: "OpenAI Realtime",
            },
            ScreenEntry {
                id: 30,
                group: "Voice & Mac",
                label: "Persona & sounds",
            },
            ScreenEntry {
                id: 31,
                group: "Voice & Mac",
                label: "Live Control",
            },
            ScreenEntry {
                id: 32,
                group: "Voice & Mac",
                label: "Active pill",
            },
            ScreenEntry {
                id: 33,
                group: "Voice & Mac",
                label: "Draw on screen",
            },
        ],
    },
    ScreenGroup {
        title: "Composer controls",
        icon: icons::Icon::Plus,
        items: &[
            ScreenEntry {
                id: 34,
                group: "Composer controls",
                label: "Attachments",
            },
            ScreenEntry {
                id: 35,
                group: "Composer controls",
                label: "Model picker",
            },
            ScreenEntry {
                id: 36,
                group: "Composer controls",
                label: "Voice commands",
            },
            ScreenEntry {
                id: 37,
                group: "Composer controls",
                label: "Meeting shortcuts",
            },
            ScreenEntry {
                id: 38,
                group: "Composer controls",
                label: "More tools",
            },
        ],
    },
    ScreenGroup {
        title: "Detail controls",
        icon: icons::Icon::Sliders,
        items: &[
            ScreenEntry {
                id: 39,
                group: "Detail controls",
                label: "Machine filter",
            },
            ScreenEntry {
                id: 40,
                group: "Detail controls",
                label: "Agent context",
            },
            ScreenEntry {
                id: 41,
                group: "Detail controls",
                label: "Compaction",
            },
            ScreenEntry {
                id: 42,
                group: "Detail controls",
                label: "Meeting sources",
            },
            ScreenEntry {
                id: 43,
                group: "Detail controls",
                label: "Drawing tools",
            },
        ],
    },
    ScreenGroup {
        title: "Recovery",
        icon: icons::Icon::Refresh,
        items: &[
            ScreenEntry {
                id: 44,
                group: "Recovery",
                label: "Model list offline",
            },
            ScreenEntry {
                id: 45,
                group: "Recovery",
                label: "Interrupted update",
            },
            ScreenEntry {
                id: 46,
                group: "Recovery",
                label: "Voice busy",
            },
            ScreenEntry {
                id: 47,
                group: "Recovery",
                label: "Disconnected audio",
            },
            ScreenEntry {
                id: 48,
                group: "Recovery",
                label: "Mac access off",
            },
        ],
    },
    ScreenGroup {
        title: "Settings pages",
        icon: icons::Icon::Sliders,
        items: &[
            ScreenEntry {
                id: 49,
                group: "Settings pages",
                label: "Appearance",
            },
            ScreenEntry {
                id: 50,
                group: "Settings pages",
                label: "Workspace",
            },
            ScreenEntry {
                id: 51,
                group: "Settings pages",
                label: "Notifications",
            },
            ScreenEntry {
                id: 52,
                group: "Settings pages",
                label: "Keyboard shortcuts",
            },
            ScreenEntry {
                id: 53,
                group: "Settings pages",
                label: "Office",
            },
            ScreenEntry {
                id: 54,
                group: "Settings pages",
                label: "Models & providers",
            },
            ScreenEntry {
                id: 55,
                group: "Settings pages",
                label: "Agents & skills",
            },
            ScreenEntry {
                id: 56,
                group: "Settings pages",
                label: "Voice & audio",
            },
            ScreenEntry {
                id: 57,
                group: "Settings pages",
                label: "Meetings",
            },
            ScreenEntry {
                id: 58,
                group: "Settings pages",
                label: "Live Control",
            },
            ScreenEntry {
                id: 59,
                group: "Settings pages",
                label: "Machine & pairing",
            },
            ScreenEntry {
                id: 60,
                group: "Settings pages",
                label: "Integrations",
            },
            ScreenEntry {
                id: 61,
                group: "Settings pages",
                label: "Privacy & permissions",
            },
            ScreenEntry {
                id: 62,
                group: "Settings pages",
                label: "App & diagnostics",
            },
            ScreenEntry {
                id: 63,
                group: "Settings pages",
                label: "Account & devices",
            },
        ],
    },
    ScreenGroup {
        title: "Access & navigation",
        icon: icons::Icon::Grid,
        items: &[
            ScreenEntry {
                id: 64,
                group: "Access & navigation",
                label: "Start YCoding",
            },
            ScreenEntry {
                id: 65,
                group: "Access & navigation",
                label: "Sign in",
            },
            ScreenEntry {
                id: 66,
                group: "Access & navigation",
                label: "Workspace invitation",
            },
            ScreenEntry {
                id: 67,
                group: "Access & navigation",
                label: "Pair a device",
            },
            ScreenEntry {
                id: 68,
                group: "Access & navigation",
                label: "Connection recovery",
            },
            ScreenEntry {
                id: 69,
                group: "Access & navigation",
                label: "Command palette",
            },
            ScreenEntry {
                id: 70,
                group: "Access & navigation",
                label: "Notifications inbox",
            },
        ],
    },
    ScreenGroup {
        title: "Session tools",
        icon: icons::Icon::Chat,
        items: &[
            ScreenEntry {
                id: 71,
                group: "Session tools",
                label: "Session library",
            },
            ScreenEntry {
                id: 72,
                group: "Session tools",
                label: "New chat location",
            },
            ScreenEntry {
                id: 73,
                group: "Session tools",
                label: "Manage session",
            },
            ScreenEntry {
                id: 74,
                group: "Session tools",
                label: "Side chats",
            },
            ScreenEntry {
                id: 75,
                group: "Session tools",
                label: "Pending messages",
            },
            ScreenEntry {
                id: 76,
                group: "Session tools",
                label: "Session goal",
            },
            ScreenEntry {
                id: 77,
                group: "Session tools",
                label: "Profile & effort",
            },
            ScreenEntry {
                id: 78,
                group: "Session tools",
                label: "Prompt map",
            },
            ScreenEntry {
                id: 79,
                group: "Session tools",
                label: "Tool details",
            },
            ScreenEntry {
                id: 80,
                group: "Session tools",
                label: "Cue & Recall",
            },
        ],
    },
    ScreenGroup {
        title: "Project coordination",
        icon: icons::Icon::Folder,
        items: &[
            ScreenEntry {
                id: 81,
                group: "Project coordination",
                label: "Workspaces",
            },
            ScreenEntry {
                id: 82,
                group: "Project coordination",
                label: "New project",
            },
            ScreenEntry {
                id: 83,
                group: "Project coordination",
                label: "Project Home",
            },
            ScreenEntry {
                id: 84,
                group: "Project coordination",
                label: "Project members",
            },
            ScreenEntry {
                id: 85,
                group: "Project coordination",
                label: "Project settings",
            },
            ScreenEntry {
                id: 86,
                group: "Project coordination",
                label: "Swarm board",
            },
            ScreenEntry {
                id: 87,
                group: "Project coordination",
                label: "Office floor",
            },
        ],
    },
    ScreenGroup {
        title: "Decisions & recovery",
        icon: icons::Icon::Check,
        items: &[
            ScreenEntry {
                id: 88,
                group: "Decisions & recovery",
                label: "Team review",
            },
            ScreenEntry {
                id: 89,
                group: "Decisions & recovery",
                label: "Agent question",
            },
            ScreenEntry {
                id: 90,
                group: "Decisions & recovery",
                label: "Structured request",
            },
            ScreenEntry {
                id: 91,
                group: "Decisions & recovery",
                label: "Guardrail decision",
            },
            ScreenEntry {
                id: 92,
                group: "Decisions & recovery",
                label: "Access request",
            },
            ScreenEntry {
                id: 93,
                group: "Decisions & recovery",
                label: "Restart recovery",
            },
            ScreenEntry {
                id: 94,
                group: "Decisions & recovery",
                label: "Decision history",
            },
            ScreenEntry {
                id: 95,
                group: "Decisions & recovery",
                label: "Skill conflict",
            },
        ],
    },
    ScreenGroup {
        title: "Files & results",
        icon: icons::Icon::Changes,
        items: &[
            ScreenEntry {
                id: 96,
                group: "Files & results",
                label: "Workspace files",
            },
            ScreenEntry {
                id: 97,
                group: "Files & results",
                label: "Compare revisions",
            },
            ScreenEntry {
                id: 98,
                group: "Files & results",
                label: "Restore changes",
            },
            ScreenEntry {
                id: 99,
                group: "Files & results",
                label: "Artifact viewer",
            },
            ScreenEntry {
                id: 100,
                group: "Files & results",
                label: "MCP app",
            },
        ],
    },
    ScreenGroup {
        title: "Management",
        icon: icons::Icon::Inspector,
        items: &[
            ScreenEntry {
                id: 101,
                group: "Management",
                label: "System overview",
            },
            ScreenEntry {
                id: 102,
                group: "Management",
                label: "Provider registry",
            },
            ScreenEntry {
                id: 103,
                group: "Management",
                label: "Provider accounts",
            },
            ScreenEntry {
                id: 104,
                group: "Management",
                label: "MCP servers",
            },
            ScreenEntry {
                id: 105,
                group: "Management",
                label: "Skills",
            },
            ScreenEntry {
                id: 106,
                group: "Management",
                label: "Plugins",
            },
            ScreenEntry {
                id: 107,
                group: "Management",
                label: "Dots",
            },
            ScreenEntry {
                id: 108,
                group: "Management",
                label: "Browser targets",
            },
            ScreenEntry {
                id: 109,
                group: "Management",
                label: "Machine manager",
            },
            ScreenEntry {
                id: 110,
                group: "Management",
                label: "Runtime diagnostics",
            },
            ScreenEntry {
                id: 111,
                group: "Management",
                label: "Updates",
            },
        ],
    },
    ScreenGroup {
        title: "Audio & access",
        icon: icons::Icon::Microphone,
        items: &[
            ScreenEntry {
                id: 112,
                group: "Audio & access",
                label: "Voice conversation",
            },
            ScreenEntry {
                id: 113,
                group: "Audio & access",
                label: "Meeting translation",
            },
            ScreenEntry {
                id: 114,
                group: "Audio & access",
                label: "Meeting without speech",
            },
            ScreenEntry {
                id: 115,
                group: "Audio & access",
                label: "Mac setup",
            },
            ScreenEntry {
                id: 116,
                group: "Audio & access",
                label: "Manual takeover",
            },
        ],
    },
    ScreenGroup {
        title: "Usage reports",
        icon: icons::Icon::Gauge,
        items: &[
            ScreenEntry {
                id: 117,
                group: "Usage reports",
                label: "Usage overview",
            },
            ScreenEntry {
                id: 118,
                group: "Usage reports",
                label: "Models",
            },
            ScreenEntry {
                id: 119,
                group: "Usage reports",
                label: "Daily usage",
            },
            ScreenEntry {
                id: 120,
                group: "Usage reports",
                label: "Hourly usage",
            },
            ScreenEntry {
                id: 121,
                group: "Usage reports",
                label: "Monthly usage",
            },
            ScreenEntry {
                id: 122,
                group: "Usage reports",
                label: "Session usage",
            },
            ScreenEntry {
                id: 123,
                group: "Usage reports",
                label: "Project usage",
            },
            ScreenEntry {
                id: 124,
                group: "Usage reports",
                label: "Performance stats",
            },
            ScreenEntry {
                id: 125,
                group: "Usage reports",
                label: "Agent usage",
            },
            ScreenEntry {
                id: 126,
                group: "Usage reports",
                label: "Prompt usage",
            },
            ScreenEntry {
                id: 127,
                group: "Usage reports",
                label: "Task usage",
            },
            ScreenEntry {
                id: 128,
                group: "Usage reports",
                label: "Model incidents",
            },
            ScreenEntry {
                id: 129,
                group: "Usage reports",
                label: "Provider limits",
            },
        ],
    },
    ScreenGroup {
        title: "Component states",
        icon: icons::Icon::Sliders,
        items: &[
            ScreenEntry {
                id: 130,
                group: "Component states",
                label: "Buttons & feedback",
            },
            ScreenEntry {
                id: 131,
                group: "Component states",
                label: "Inputs & selectors",
            },
            ScreenEntry {
                id: 132,
                group: "Component states",
                label: "Loading & recovery",
            },
            ScreenEntry {
                id: 133,
                group: "Component states",
                label: "Overlays & sheets",
            },
            ScreenEntry {
                id: 134,
                group: "Component states",
                label: "Composer states",
            },
            ScreenEntry {
                id: 135,
                group: "Component states",
                label: "Motion & typography",
            },
        ],
    },
];

pub(super) fn entry(id: usize) -> Option<&'static ScreenEntry> {
    GROUPS
        .iter()
        .flat_map(|group| group.items.iter())
        .find(|item| item.id == id)
}

pub(super) fn sanitize_endpoint(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "default".into();
    }
    let without_fragment = trimmed.split('#').next().unwrap_or(trimmed);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    let (scheme, rest) = match without_query.split_once("://") {
        Some((scheme, rest)) => (Some(scheme.to_ascii_lowercase()), rest),
        None => (None, without_query),
    };
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
        .to_ascii_lowercase();
    match scheme {
        Some(scheme) => format!("{scheme}://{host}{path}"),
        None => format!("{host}{path}"),
    }
}

pub(super) fn office_scope(settings: &Settings) -> String {
    match settings.mode {
        Mode::Own => "own".into(),
        Mode::Shared => {
            let endpoint = settings
                .shared_endpoint
                .as_deref()
                .map_or_else(|| "default".to_owned(), sanitize_endpoint);
            format!("shared:{endpoint}")
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Guide {
    generation: u64,
    index: usize,
}

struct Scene {
    screen: usize,
    title: &'static str,
    duration: u64,
}

const fn scene(screen: usize, title: &'static str, duration: u64) -> Scene {
    Scene {
        screen,
        title,
        duration,
    }
}

const SCENES: [Scene; 12] = [
    scene(24, "Live transcript", 2900),
    scene(24, "Jump to a decision", 1900),
    scene(26, "Ask while you work", 3300),
    scene(2, "Board", 2150),
    scene(3, "Timeline", 1950),
    scene(18, "Interactive answer", 2000),
    scene(18, "Explore the assembly", 2350),
    scene(18, "Inspect a part", 2300),
    scene(56, "Audition a voice", 4600),
    scene(58, "Live Control", 4700),
    scene(33, "Draw on screen", 2600),
    scene(27, "Meeting recap", 3000),
];

impl Guide {
    fn scene(self) -> &'static Scene {
        &SCENES[self.index]
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Action {
    OpenIndex,
    StartGuide,
    NextScene(Guide),
    OpenScene(Guide),
    ExitGuide,
    Close,
    Step(usize),
    EndReview,
    ToggleCheck(usize, u64),
    RecheckAll(u64),
    JumpFirstMatch,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TeamOpsRoute {
    Projects,
    TeamTree,
    Subagents,
    Shells,
    AgentDetail,
    ShellOutput,
    MachineFilter,
}

impl TeamOpsRoute {
    pub(super) fn for_screen(id: usize) -> Option<Self> {
        match id {
            7 => Some(Self::Projects),
            8 => Some(Self::TeamTree),
            9 => Some(Self::Subagents),
            10 => Some(Self::Shells),
            11 => Some(Self::AgentDetail),
            12 => Some(Self::ShellOutput),
            39 => Some(Self::MachineFilter),
            _ => None,
        }
    }

    pub(super) fn page(self) -> Page {
        match self {
            Self::Projects => Page::Projects,
            Self::TeamTree
            | Self::Subagents
            | Self::Shells
            | Self::AgentDetail
            | Self::ShellOutput
            | Self::MachineFilter => Page::Team,
        }
    }

    pub(super) fn subview_label(self) -> Option<&'static str> {
        match self {
            Self::Projects => None,
            Self::TeamTree => Some("Tree"),
            Self::Subagents => Some("Subagents"),
            Self::Shells => Some("Shells"),
            Self::AgentDetail => Some("Subagents · detail"),
            Self::ShellOutput => Some("Shells · output"),
            Self::MachineFilter => Some("Tree · machine filter"),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedReview {
    version: u32,
    scopes: BTreeMap<String, BTreeSet<usize>>,
}

pub(super) struct ReviewStore {
    scopes: BTreeMap<String, BTreeSet<usize>>,
    scope: String,
    scope_generation: u64,
    guide_generation: u64,
    guide: Option<Guide>,
    timer: Option<gpui::Task<()>>,
    pub review_at: Option<usize>,
    pub decision: Option<usize>,
    pub sidebar: Option<usize>,
    save_failed: bool,
    pending_workspace: Option<usize>,
    pub(super) new_chat_location: bool,
    pub(super) model_page: bool,
    pub index_open: bool,
    pub query: String,
    opener_focus: Option<FocusHandle>,
    path: PathBuf,
}

impl ReviewStore {
    pub(super) fn load(path: PathBuf, scope: String) -> Self {
        let scopes = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<PersistedReview>(&raw).ok())
            .filter(|persisted| persisted.version == REVIEW_SCHEMA_VERSION)
            .map(|persisted| {
                persisted
                    .scopes
                    .into_iter()
                    .map(|(key, values)| {
                        let filtered = values
                            .into_iter()
                            .filter(|id| (1..=TOTAL_SCREENS).contains(id))
                            .collect();
                        (key, filtered)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            scopes,
            scope,
            scope_generation: 0,
            guide_generation: 0,
            guide: None,
            timer: None,
            review_at: None,
            decision: None,
            sidebar: None,
            save_failed: false,
            pending_workspace: None,
            new_chat_location: false,
            model_page: false,
            index_open: false,
            query: String::new(),
            opener_focus: None,
            path,
        }
    }

    fn start_guide(&mut self) {
        self.guide_generation += 1;
        self.guide = Some(Guide {
            generation: self.guide_generation,
            index: 0,
        });
    }

    fn advance_guide(&mut self, current: Guide) {
        if self.guide != Some(current) {
            return;
        }
        self.end_guide();
        if current.index + 1 < SCENES.len() {
            self.guide = Some(Guide {
                index: current.index + 1,
                ..current
            });
        }
    }

    pub(super) fn end_guide(&mut self) {
        self.timer = None;
        self.guide = None;
    }

    pub(super) fn guiding(&self) -> bool {
        self.guide.is_some()
    }

    pub(super) fn preview(&self) -> Option<crate::atelier::View> {
        match self.guide?.scene().screen {
            2 => Some(crate::atelier::View::Canvas),
            3 => Some(crate::atelier::View::Timeline),
            18 => Some(crate::atelier::View::Focus),
            _ => None,
        }
    }

    fn save_checks(&mut self, checked: BTreeSet<usize>) {
        if self.scope.is_empty() {
            return;
        }
        let mut payload = PersistedReview {
            version: REVIEW_SCHEMA_VERSION,
            scopes: self.scopes.clone(),
        };
        if checked.is_empty() {
            payload.scopes.remove(&self.scope);
        } else {
            payload.scopes.insert(self.scope.clone(), checked);
        }
        self.save_failed = serde_json::to_vec(&payload)
            .map_err(|_| ())
            .and_then(|bytes| crate::preferences::write_atomic(&self.path, &bytes, "screen-review"))
            .is_err();
        if !self.save_failed {
            self.scopes = payload.scopes;
        }
    }

    pub(super) fn set_scope(&mut self, scope: String) {
        if self.scope != scope {
            let resolving = self.scope.is_empty();
            self.scope = scope;
            self.scope_generation += 1;
            self.save_failed = false;
            if resolving {
                return;
            }
            self.end_guide();
            self.pending_workspace = None;
            self.review_at = None;
            self.index_open = false;
            self.query.clear();
        }
    }

    fn request_workspace(&mut self, id: usize) {
        self.pending_workspace =
            matches!(id, 7..=12 | 34..=39 | 44 | 73..=76 | 78..=80 | 82..=86 | 94).then_some(id);
    }

    pub(super) fn take_workspace(&mut self, state: &crate::ui::State) -> Option<usize> {
        use crate::ui::Read;
        match (self.pending_workspace?, state.page) {
            (34..=38 | 44 | 73..=76 | 78..=80, Page::Chat) => self.pending_workspace.take(),
            (super::decision_history::SCREEN_ID, Page::Chat)
                if crate::companion::Owner::current(state).is_some() =>
            {
                self.pending_workspace.take()
            }
            (7 | 82, Page::Projects) => self.pending_workspace.take(),
            (83..=86, Page::Projects) if !matches!(state.projects, Read::Loading) => {
                self.pending_workspace.take()
            }
            (8..=12 | 39, Page::Team) => {
                if let Some(selected) = &state.chat.selected_session
                    && !matches!(state.team, Read::Failed(_))
                    && !crate::view::visible(&state.team, state.connection.revision())
                        .is_some_and(|team| team.session_id == *selected)
                {
                    return None;
                }
                self.pending_workspace.take()
            }
            _ => None,
        }
    }

    pub(super) fn cancel_workspace(&mut self) {
        self.pending_workspace = None;
    }

    pub(super) fn set_query(&mut self, query: String) {
        self.query = query;
    }

    pub(super) fn filtered_groups(&self) -> Vec<(&'static ScreenGroup, Vec<&'static ScreenEntry>)> {
        let needle = self.query.trim().to_ascii_lowercase();
        GROUPS
            .iter()
            .filter_map(|group| {
                let items: Vec<&'static ScreenEntry> = group
                    .items
                    .iter()
                    .filter(|item| {
                        if needle.is_empty() {
                            return true;
                        }
                        let padded = format!("{:02}", item.id);
                        let raw_id = item.id.to_string();
                        padded.contains(&needle)
                            || raw_id.contains(&needle)
                            || item.label.to_ascii_lowercase().contains(&needle)
                            || item.group.to_ascii_lowercase().contains(&needle)
                    })
                    .collect();
                (!items.is_empty()).then_some((group, items))
            })
            .collect()
    }

    pub(super) fn first_match(&self) -> Option<usize> {
        self.filtered_groups()
            .first()
            .and_then(|(_, items)| items.first())
            .map(|item| item.id)
    }

    fn current_set(&self) -> Option<&BTreeSet<usize>> {
        if self.scope.is_empty() {
            return None;
        }
        self.scopes.get(&self.scope)
    }

    pub(super) fn is_checked(&self, id: usize) -> bool {
        self.current_set().is_some_and(|set| set.contains(&id))
    }

    pub(super) fn checked_count(&self) -> usize {
        self.current_set().map_or(0, BTreeSet::len)
    }

    pub(super) fn toggle_check(&mut self, id: usize) {
        if !(1..=TOTAL_SCREENS).contains(&id) {
            return;
        }
        let mut checked = self.current_set().cloned().unwrap_or_default();
        if !checked.insert(id) {
            checked.remove(&id);
        }
        self.save_checks(checked);
    }

    pub(super) fn clear_all(&mut self) {
        self.save_checks(BTreeSet::new());
    }

    pub(super) fn next_unchecked(&self) -> usize {
        (1..=TOTAL_SCREENS)
            .find(|id| !self.is_checked(*id))
            .unwrap_or(1)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Origin {
    Jump,
    WorkspaceTool,
}

fn file_destination(id: usize) -> Option<crate::files::Screen> {
    match id {
        20 => Some(crate::files::Screen::ArtifactViewer),
        22 => Some(crate::files::Screen::CompareRevisions),
        _ => crate::files::Screen::from_id(u16::try_from(id).ok()?),
    }
}

impl Desktop {
    fn close_screen_index(&mut self, window: &mut Window, cx: &mut App) {
        self.screen_index.index_open = false;
        self.screen_index.query.clear();
        self.inputs.remove(SEARCH_FIELD);
        if let Some(handle) = self.screen_index.opener_focus.take() {
            window.focus(&handle, cx);
        }
    }

    pub(super) fn open_screen_destination(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        self.route_screen(id, Origin::Jump, window, cx);
    }

    pub(super) fn route_screen(
        &mut self,
        id: usize,
        origin: Origin,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        self.quick_panel = None;
        self.composer_menu = None;
        self.component_page = None;
        self.screen_index.decision = None;
        self.companion.page = companion_page_for_screen(id);
        if super::meeting::Screen::from_id(id).is_some() {
            self.open_meeting_screen(id, window, cx);
            return;
        }
        if let Some(main) = self.main_window {
            let review = self.screen_index.review_at.take().is_some();
            if main
                .update(cx, |root, window, cx| {
                    if let Some(desktop) = &mut root.0 {
                        desktop.screen_index.review_at = review.then_some(id);
                        desktop.open_screen_destination(id, window, cx);
                        if !super::offscreen_fixture(cx) {
                            super::activate_interactive_window(window, cx);
                        }
                        cx.notify();
                    }
                })
                .is_err()
            {
                self.notice = Some("The main window has closed.".into());
            }
            return;
        }
        if !matches!(id, 28..=30 | 46 | 112)
            && self.voice.lab.as_ref().is_some_and(|host| {
                host.screen.is_some() && host.lab.playing().is_none() && !host.lab.dirty()
            })
        {
            self.close_voice_lab(window, cx);
        }
        if !matches!(id, 31..=33 | 43 | 48) {
            self.live.open_surface = None;
        }
        let file = file_destination(id);
        if file.is_none() {
            self.files_panel.active = None;
        }
        if self.pane == Pane::Models && id != 35 {
            self.handle(HostAction::CloseModels, window, cx);
        }
        if self.palette.is_open() && id != 69 {
            self.close_palette(window, cx);
        }
        if self.atelier_switcher && id != 4 {
            self.close_switcher(window, cx);
        }
        self.team_ops_route = None;
        self.screen_index.cancel_workspace();
        if !matches!(id, 101..=111) {
            self.management_console.open = None;
        }
        if !matches!(id, 101..=109) && self.system.is_some() {
            self.system = None;
            self.clear_pairing_disclosure();
            self.reset_service_form();
            self.system_opener = None;
        }
        if page_without_session(id, self.state.chat.selected_session.as_deref()).is_some() {
            self.companion.page = None;
            self.files_panel.active = None;
            if self.state.page != Page::Chat {
                self.dispatch(Intent::Show(Page::Chat));
            }
            self.decision_history = None;
            self.pane = Pane::Transcript;
            self.screen_index.decision = Some(id);
            self.screen_index.sidebar = None;
            cx.notify();
            return;
        }
        if id == 116 && self.taken_over() {
            self.access_card = None;
            self.open_screen(id, window, cx);
            cx.notify();
            return;
        }
        self.access_card = super::access::Card::for_screen(id, &self.state.connection);
        if self.access_card == Some(super::access::Card::Pairing) {
            self.read_remote_status();
        }
        if self.access_card == Some(super::access::Card::MacSetup) {
            self.live_action(super::live_control::Action::RecheckAccess, window, cx);
        }
        if self.access_card.is_some() {
            self.dispatch(Intent::Show(Page::Settings));
            cx.notify();
            return;
        }
        if id == 68 {
            self.open_settings_page(59, window, cx);
            if !self.state.chat.outbox.is_empty() || !self.sent_requests.is_empty() {
                self.notice = Some(
                    "Check the Session for pending requests and receipts before retrying.".into(),
                );
            }
            cx.notify();
            return;
        }
        let dock = shell::quick_panel::transition_for_screen(id);
        if file.is_some() || dock.is_some() {
            if origin == Origin::Jump {
                self.dispatch(Intent::Show(Page::Chat));
                self.set_atelier_view(match id {
                    2 => crate::atelier::View::Canvas,
                    3 => crate::atelier::View::Timeline,
                    _ => crate::atelier::View::Focus,
                });
                if id == 2 {
                    self.board
                        .select_scope(super::atelier::board::Scope::Prompt);
                }
                self.sync_evidence_tab();
            }
            self.pane = Pane::Transcript;
        }
        if let Some(screen) = file {
            self.open_files_screen(screen, id == 22, window, cx);
            self.screen_index.sidebar = (96..=100).contains(&id).then_some(id);
            cx.notify();
            return;
        }
        if let Some(route) = TeamOpsRoute::for_screen(id) {
            self.dispatch(Intent::Show(route.page()));
            if route.page() == Page::Team {
                self.team_ops_route = Some(route);
            }
            self.screen_index.request_workspace(id);
            cx.notify();
            return;
        }
        if let Some(reset) = dock {
            if reset.close_left_sessions && self.reading.left {
                self.reading_action(super::reading::Action::Left, window, cx);
            }
            if reset.close_companion && self.inspector_open() {
                self.handle_companion(super::companion::Action::Close, window, cx);
            }
            if let Some(tab) = reset.companion_tab {
                self.handle_companion(super::companion::Action::Show(tab), window, cx);
            }
            self.quick_panel = reset.quick_panel;
            cx.notify();
            return;
        }
        if let Some(action) = companion_action_for_screen(id) {
            if self.state.page != Page::Chat {
                self.dispatch(Intent::Show(Page::Chat));
            }
            self.pane = Pane::Transcript;
            self.handle_companion(action, window, cx);
            cx.notify();
            return;
        }
        match id {
            117..=129 => {
                self.dispatch(Intent::Show(Page::Usage));
                if let Some(view) = crate::usage::View::for_screen(id) {
                    self.write(Intent::Usage(crate::usage::Control::Select(view)));
                }
            }
            18 | 19 | 45 => {
                self.open_intelligent_screen(id, window, cx);
            }
            28..=30 | 46 | 112 => self.open_voice_screen(id, window, cx),
            31..=33 | 43 | 48 => {
                self.open_screen(id, window, cx);
            }
            34..=38 | 44 => {
                self.set_atelier_view(crate::atelier::View::Focus);
                if self.state.page != Page::Chat {
                    self.dispatch(Intent::Show(Page::Chat));
                    self.screen_index.request_workspace(id);
                } else {
                    self.open_composer_screen(id, window, cx);
                }
            }
            49..=63 => {
                self.open_settings_page(id, window, cx);
            }
            71 => {
                self.dispatch(Intent::Show(Page::Sessions));
            }
            72 => {
                self.dispatch(Intent::Show(Page::Workspaces));
                self.screen_index.new_chat_location = true;
            }
            73..=76 | 78..=80 => {
                if self.state.page != Page::Chat && self.state.chat.session.is_some() {
                    self.dispatch(Intent::Show(Page::Chat));
                    self.screen_index.request_workspace(id);
                } else {
                    if id == 76 && self.state.chat.session.is_some() {
                        self.goal_command(String::new(), window, cx);
                    }
                    self.open_session_screen(id, window, cx);
                }
            }
            77 => {
                if self.state.page != Page::Chat {
                    self.dispatch(Intent::Show(Page::Chat));
                }
                self.handle(HostAction::Pane(Pane::Models), window, cx);
                self.screen_index.model_page = true;
            }
            81 => {
                self.dispatch(Intent::Show(Page::Workspaces));
            }
            82..=86 => {
                if self.state.page != Page::Projects {
                    self.dispatch(Intent::Show(Page::Projects));
                }
                self.screen_index.request_workspace(id);
                cx.notify();
            }
            87 => {
                self.open_office();
            }
            88..=93 => {
                if self.state.page != Page::Chat {
                    self.dispatch(Intent::Show(Page::Chat));
                }
                self.pane = Pane::Transcript;
                self.screen_index.decision = Some(id);
                if let Some((key, _)) = super::requests::request_key_for_screen(
                    &self.state,
                    &self.sent_requests,
                    &self.sent_child_answers,
                    id,
                )
                .filter(|_| id != 88)
                {
                    self.open_request(key, window, cx);
                }
            }
            super::decision_history::SCREEN_ID => {
                if self.state.page != Page::Chat {
                    self.dispatch(Intent::Show(Page::Chat));
                }
                if crate::companion::Owner::current(&self.state).is_some() {
                    self.open_decision_history();
                } else {
                    self.screen_index.request_workspace(id);
                }
            }
            95 => {
                self.open_settings_page(55, window, cx);
                self.handle(
                    HostAction::System(management::Tab::AgentsSkills),
                    window,
                    cx,
                );
                self.screen_index.decision = Some(id);
            }
            101..=111 => {
                self.open_management_screen(id, window, cx);
            }
            id if super::component_states::SCREENS.contains(&id) => {
                self.system = None;
                self.management_console.open = None;
                self.component_page = Some(id);
            }
            _ => {}
        }
        self.screen_index.sidebar = matches!(id, 82..=86 | 96..=100).then_some(id);
        cx.notify();
    }

    pub(super) fn sync_screen_scope(&mut self) {
        let key = self
            .account
            .screen_scope(&self.state.system, self.state.connection.revision());
        self.screen_index.set_scope(key.unwrap_or_default());
    }

    fn arm_guide(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        let Some(step) = self.screen_index.guide else {
            return;
        };
        if !super::motion_enabled(self.appearance.animations, window, cx) {
            return;
        }
        self.screen_index.timer = Some(cx.spawn_in(window, async move |root, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(step.scene().duration))
                .await;
            let _ = root.update_in(cx, |root, window, cx| {
                let Some(desktop) = root.0.as_mut() else {
                    return;
                };
                if desktop.screen_index.guide != Some(step) {
                    return;
                }
                if super::motion_enabled(desktop.appearance.animations, window, cx) {
                    desktop.screen_index.advance_guide(step);
                    desktop.arm_guide(window, cx);
                } else {
                    desktop.screen_index.end_guide();
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn screen_index_action(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        self.sync_screen_scope();
        match action {
            Action::StartGuide if self.screen_index.index_open => {
                self.close_screen_index(window, cx);
                self.screen_index.start_guide();
                self.arm_guide(window, cx);
            }
            Action::StartGuide => return,
            Action::NextScene(step) => {
                if self.screen_index.guide != Some(step) {
                    return;
                }
                self.screen_index.advance_guide(step);
                self.arm_guide(window, cx);
            }
            Action::ExitGuide => self.screen_index.end_guide(),
            Action::OpenScene(step) => {
                if self.screen_index.guide != Some(step) {
                    return;
                }
                self.screen_index.end_guide();
                self.screen_index.review_at = None;
                self.open_screen_destination(step.scene().screen, window, cx);
            }
            Action::OpenIndex => {
                self.screen_index.end_guide();
                self.composer_menu = None;
                if self.screen_index.index_open {
                    self.close_screen_index(window, cx);
                } else {
                    self.screen_index.opener_focus = window.focused(cx);
                    self.screen_index.index_open = true;
                    self.focus_field(SEARCH_FIELD, window, cx);
                }
            }
            Action::Close => {
                self.close_screen_index(window, cx);
            }
            Action::Step(id) => {
                if (1..=TOTAL_SCREENS).contains(&id) {
                    self.close_screen_index(window, cx);
                    self.screen_index.review_at = Some(id);
                    self.open_screen_destination(id, window, cx);
                }
            }
            Action::JumpFirstMatch => {
                if let Some(id) = self.screen_index.first_match() {
                    self.close_screen_index(window, cx);
                    self.screen_index.review_at = Some(id);
                    self.open_screen_destination(id, window, cx);
                }
            }
            Action::EndReview => {
                self.component_page = None;
                self.screen_index.cancel_workspace();
                self.screen_index.review_at = None;
                self.close_screen_index(window, cx);
            }
            Action::ToggleCheck(id, generation) => {
                if generation == self.screen_index.scope_generation {
                    self.screen_index.toggle_check(id);
                }
            }
            Action::RecheckAll(generation) => {
                if generation != self.screen_index.scope_generation
                    || self.screen_index.scope.is_empty()
                {
                    return;
                }
                self.screen_index.clear_all();
                if self.screen_index.save_failed {
                    cx.notify();
                    return;
                }
                self.close_screen_index(window, cx);
                self.screen_index.review_at = Some(1);
                self.open_screen_destination(1, window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn screen_index_overlay(
        &mut self,
        palette: ShellPalette,
        animate: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let query = self.screen_index.query.clone();
        let search_input = self.field(
            SEARCH_FIELD,
            "Search screens by number or name",
            &query,
            None,
            window,
            cx,
        );
        let viewport = window.viewport_size();
        let dialog_width = (f32::from(viewport.width) * 0.95).min(926.);
        let dialog_height = f32::from(viewport.height) * 0.92;
        let inner_width = dialog_width - 48.;
        let columns = ((inner_width + 26.) / 271.).floor().clamp(1., 3.);
        let group_width = ((inner_width + 26.) / columns - 26.).floor();

        let generation = self.screen_index.scope_generation;
        let checked = self.screen_index.checked_count();
        let all_done = checked == TOTAL_SCREENS;
        let next = self.screen_index.next_unchecked();
        let filtered = self.screen_index.filtered_groups();
        let matched: usize = filtered.iter().map(|(_, items)| items.len()).sum();
        let tx = self.sender.clone();
        let close_tx = tx.clone();

        let backdrop = div()
            .id("screen-index-backdrop")
            .debug_selector(|| "screen-index-backdrop".into())
            .absolute()
            .inset_0()
            .bg(shell::alpha(0x050810, 0.56))
            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                let _ = close_tx.try_send(HostAction::ScreenIndex(Action::Close));
            });

        let mut grid = div()
            .flex()
            .flex_wrap()
            .items_start()
            .gap_x(px(26.))
            .gap_y(px(24.))
            .w_full();
        for (group, items) in filtered {
            let mut section = column().flex_none().w(px(group_width)).gap_0().child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(17.))
                    .mb_2()
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(palette.note_graphic))
                    .child(icons::icon(group.icon, 16., palette.note_graphic))
                    .child(group.title),
            );
            for item in items {
                let id = item.id;
                let is_checked = self.screen_index.is_checked(id);
                let is_here = self.screen_index.review_at == Some(id);
                let label = div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .w(px(24.))
                            .font_family(crate::fonts::MONO_FAMILY)
                            .text_size(px(12.))
                            .text_color(rgb(palette.tertiary_ink))
                            .child(format!("{id:02}")),
                    )
                    .child(div().min_w_0().whitespace_normal().child(item.label));
                let jump = super::gpui_view::action_button_with_body(
                    format!("screen-index-jump-{id}"),
                    label,
                    format!("Open {id:02} {}", item.label),
                    None,
                    {
                        let sender = tx.clone();
                        Rc::new(move || {
                            let _ = sender.try_send(HostAction::ScreenIndex(Action::Step(id)));
                        })
                    },
                )
                .flex()
                .flex_1()
                .min_w_0()
                .min_h(px(34.))
                .items_center()
                .px_1()
                .py_0()
                .text_size(px(14.))
                .line_height(px(19.))
                .text_color(rgb(if is_here {
                    palette.current_ink
                } else {
                    palette.ink
                }))
                .hover(move |style| style.bg(rgb(palette.hover)));
                let circle = div()
                    .flex()
                    .size(px(15.))
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(if is_checked {
                        palette.accent_graphic
                    } else {
                        palette.subtle
                    }))
                    .when(is_checked, |mark| {
                        mark.child(icons::icon(icons::Icon::Check, 11., palette.current_ink))
                    });
                let check = if self.screen_index.scope.is_empty() {
                    super::gpui_view::disabled_button(
                        format!("screen-index-check-{id}"),
                        "",
                        format!("Mark {} checked", item.label),
                    )
                    .child(circle)
                } else {
                    super::gpui_view::action_button_with_body(
                        format!("screen-index-check-{id}"),
                        circle,
                        format!("Mark {} checked", item.label),
                        Some(is_checked),
                        {
                            let sender = tx.clone();
                            Rc::new(move || {
                                let _ = sender.try_send(HostAction::ScreenIndex(
                                    Action::ToggleCheck(id, generation),
                                ));
                            })
                        },
                    )
                }
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .p_0()
                .size(px(30.));
                section = section.child(
                    div()
                        .id(format!("screen-index-row-{id}"))
                        .flex()
                        .items_center()
                        .w_full()
                        .min_h(px(35.))
                        .border_b_1()
                        .border_color(shell::alpha(palette.divider, 0.55))
                        .when(is_here, |row| row.bg(rgb(palette.current)))
                        .child(jump)
                        .child(check),
                );
            }
            grid = grid.child(section);
        }

        let summary = if query.trim().is_empty() {
            format!("{checked} of {TOTAL_SCREENS} checked")
        } else {
            format!("{matched} of {TOTAL_SCREENS} matching · {checked} checked")
        };

        let primary_label = if all_done {
            "Recheck all"
        } else if checked > 0 {
            "Continue"
        } else {
            "Start review"
        };
        let primary_action = if all_done {
            Action::RecheckAll(generation)
        } else {
            Action::Step(next)
        };

        let body = if matched == 0 {
            div()
                .id("screen-index-empty")
                .py_6()
                .text_size(px(13.))
                .text_color(rgb(palette.tertiary_ink))
                .child("No screens match your search.")
                .into_any_element()
        } else {
            grid.into_any_element()
        };

        let dialog = div()
            .id("screen-index-dialog")
            .debug_selector(|| "screen-index-dialog".into())
            .role(Role::Dialog)
            .aria_label("Screen index")
            .relative()
            .flex()
            .flex_col()
            .w(px(dialog_width))
            .h(px(dialog_height))
            .rounded(px(21.))
            .overflow_hidden()
            .bg(rgb(palette.sheet))
            .border_1()
            .border_color(rgb(palette.divider))
            .shadow(shell::lifted(palette))
            .occlude()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .h(px(85.))
                    .px(px(24.))
                    .items_center()
                    .gap_4()
                    .border_b_1()
                    .border_color(rgb(palette.divider))
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(21.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.ink))
                                    .child("Screen index"),
                            )
                            .child(
                                div()
                                    .id("screen-index-total")
                                    .text_size(px(13.))
                                    .text_color(rgb(palette.current_ink))
                                    .child(summary),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .px(px(14.))
                            .w(px((dialog_width - 50.) * 0.33))
                            .h(px(38.))
                            .rounded(px(11.))
                            .bg(rgb(palette.canvas))
                            .border_1()
                            .border_color(rgb(palette.divider))
                            .child(div().flex_1().min_w_0().child(search_input)),
                    )
                    .child(self.icon_chip(
                        "screen-index-close",
                        "Close screen index",
                        icons::Icon::Close,
                        palette,
                        HostAction::ScreenIndex(Action::Close),
                    )),
            )
            .child(
                div()
                    .id("screen-index-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(23.))
                    .py(px(20.))
                    .child(body),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .h(px(65.))
                    .px(px(24.))
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .border_t_1()
                    .border_color(rgb(palette.divider))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(14.))
                            .text_color(rgb(palette.tertiary_ink))
                            .child(if self.screen_index.scope.is_empty() {
                                "Sign in and pair this Mac to save checks."
                            } else if self.screen_index.save_failed {
                                "Checks could not be saved. Retry after restoring storage."
                            } else {
                                "Checks stay on this Mac"
                            }),
                    )
                    .child(
                        self.button(
                            "screen-index-guide",
                            "Guided tour",
                            None,
                            HostAction::ScreenIndex(Action::StartGuide),
                        )
                        .debug_selector(|| "screen-index-guide".into())
                        .text_color(rgb(palette.current_ink)),
                    )
                    .child(
                        self.button(
                            "screen-index-primary",
                            primary_label,
                            None,
                            HostAction::ScreenIndex(primary_action),
                        )
                        .px_4()
                        .h(px(40.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(10.))
                        .bg(rgb(palette.accent_solid))
                        .text_size(px(15.))
                        .text_color(rgb(palette.on_accent))
                        .font_weight(FontWeight::SEMIBOLD),
                    ),
            );

        let wrapped = if animate {
            motion::directory(dialog, dialog_width, dialog_height)
        } else {
            dialog.into_any_element()
        };

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(backdrop)
            .child(wrapped)
            .into_any_element()
    }

    pub(super) fn index_page(&self) -> Option<usize> {
        if let Some(page) = self.voice_index_page() {
            return Some(page);
        }
        let session = self.state.chat.selected_session.as_deref();
        index_page_for(
            self.tools
                .as_ref()
                .and_then(|editor| editor.tab.screen())
                .map(|(screen, _)| screen),
            self.screen_index.decision.filter(|id| {
                self.state.page == Page::Chat
                    && (needs_session_line(*id).is_none()
                        || page_without_session(*id, session).is_some())
            }),
            self.decision_history_visible(),
            self.component_page,
            self.sidebar_screen()
                .filter(|_| self.state.page != Page::Usage),
        )
    }

    pub(super) fn close_index_page(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        if self.voice_index_page().is_some() {
            self.close_voice_lab(window, cx);
            return;
        }
        if self.tools.is_some() && !self.leave_tool_page(window, cx) {
            return;
        }
        self.companion.page = None;
        self.dispatch(Intent::Show(Page::Chat));
        cx.notify();
    }

    pub(super) fn sidebar_screen(&self) -> Option<usize> {
        if self.state.page == Page::Usage {
            let covered = self.component_page.is_some()
                || self.management_console.open.is_some()
                || self.system.is_some()
                || self.tools.is_some()
                || self.chrome_proposal.is_some()
                || self.decision_history_visible();
            return usage_sidebar(self.state.usage_query.view, covered);
        }
        self.screen_index.sidebar.filter(|id| match id {
            82..=86 => self.state.page == Page::Projects,
            _ => self.state.page == Page::Chat && self.companion_page(),
        })
    }

    pub(super) fn session_page(
        &mut self,
        id: usize,
        line: &'static str,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> gpui::Div {
        let (group, title) =
            entry(id).map_or(("", "Open a Session"), |entry| (entry.group, entry.label));
        let rail = self.pages_rail(id, window, cx, palette);
        let body = column()
            .w_full()
            .max_w(px(760.))
            .mx_auto()
            .px(px(40.))
            .py(px(36.))
            .gap(px(20.))
            .child(v3_head(group, title, palette))
            .child(
                div()
                    .text_size(px(15.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(crate::gpui_view::spoken(Role::Status, line, line)),
            );
        div()
            .debug_selector(|| "session-page".into())
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .children(rail)
            .child(div().flex_1().min_w_0().child(body))
    }

    pub(super) fn decision_page(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> gpui::Stateful<gpui::Div> {
        let title = entry(id).map_or("Team review", |entry| entry.label);
        let rail = self.pages_rail(id, window, cx, palette);
        let items = self
            .state
            .connection
            .revision()
            .and_then(|revision| {
                crate::view::visible(&self.state.chat.requests, Some(revision)).map(|requests| {
                    requests
                        .iter()
                        .filter(|item| {
                            !crate::view::is_suppressed_recovery_question(item, requests)
                        })
                        .map(|item| {
                            (
                                crate::view::RequestKey::new(revision, item),
                                crate::view::request_header(item, None, None),
                                item.title.clone(),
                                asker(&self.state, &item.owner_session_id),
                                if item.is_question_form() {
                                    super::icons::Icon::Help
                                } else {
                                    request_glyph(&item.kind)
                                },
                                item.created,
                            )
                        })
                        .collect::<Vec<_>>()
                })
            })
            .unwrap_or_default();
        let open = self.request.is_some() && id != 88;
        let mut body = column()
            .w_full()
            .max_w(px(760.))
            .mx_auto()
            .px(px(40.))
            .py(px(36.))
            .gap(px(20.))
            .child(v3_head("Decisions & recovery", title, palette));
        let mut actions = div().flex().flex_wrap().gap(px(8.));
        let links: &[(&'static str, &'static str, usize)] = if id == 88 {
            &[
                ("decision-history", "Decision history", 94),
                ("decision-changes", "Changes", 97),
            ]
        } else {
            &[
                ("decision-all", "All requests", 88),
                ("decision-history", "Decision history", 94),
            ]
        };
        for &(key, label, target) in links {
            if target == id {
                continue;
            }
            let sender = self.sender.clone();
            actions = actions.child(
                crate::gpui_view::action_button_with_body(
                    key.into(),
                    div().child(label),
                    label.into(),
                    None,
                    Rc::new(move || {
                        let _ = sender.try_send(HostAction::OpenScreen(target));
                    }),
                )
                .px(px(12.))
                .py(px(6.))
                .rounded(px(8.))
                .bg(rgb(palette.sheet))
                .border_1()
                .border_color(rgb(palette.divider)),
            );
        }
        let mut below = Some(actions);
        if id == 88 {
            body = body.children(below.take());
        }
        if open {
            if let Some(item) = self.request.as_ref().map(|editor| editor.item.clone()) {
                body = body.child(
                    div()
                        .debug_selector(|| "decision-asker".into())
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .pb(px(12.))
                        .border_b_1()
                        .border_color(rgb(palette.divider))
                        .child(super::icons::icon(
                            super::icons::Icon::Clock,
                            18.,
                            palette.accent_graphic,
                        ))
                        .child(
                            column()
                                .child(
                                    div()
                                        .text_color(rgb(palette.ink))
                                        .child(asker(&self.state, &item.owner_session_id)),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(rgb(palette.secondary_ink))
                                        .child(waiting_for(super::shell::now_ms(), item.created)),
                                ),
                        ),
                );
                if matches!(
                    item.kind,
                    crate::ui::RequestKind::Review(crate::ui::ReviewKind::Recovery)
                ) {
                    let question = if item.title.is_empty() {
                        "Continue the interrupted run?".to_owned()
                    } else {
                        crate::view::safe_text(&item.title)
                    };
                    body = body.child(
                        div()
                            .text_size(px(16.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .child(question),
                    );
                }
            }
            body = body.child(self.request_panel(window, cx));
        } else if id == 88 && !items.is_empty() {
            let now = super::shell::now_ms();
            for (index, (key, header, detail, asker, glyph, created)) in
                items.into_iter().enumerate()
            {
                let question = if detail.is_empty() {
                    crate::view::safe_text(&header)
                } else {
                    crate::view::safe_text(&detail)
                };
                let origin = pending_origin(&asker, &header, now, created);
                let sender = self.sender.clone();
                body = body.child(
                    crate::gpui_view::action_button_with_body(
                        format!("decision-row-{index}"),
                        div()
                            .flex()
                            .w_full()
                            .items_center()
                            .gap(px(12.))
                            .child(super::icons::icon(glyph, 18., palette.accent_graphic))
                            .child(
                                column()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        div().text_color(rgb(palette.ink)).child(question.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(rgb(palette.secondary_ink))
                                            .child(origin.clone()),
                                    ),
                            )
                            .child(super::settings_pages::chevron_right(
                                16.,
                                palette.secondary_ink,
                            )),
                        format!("{question}. {origin}"),
                        None,
                        Rc::new(move || {
                            let _ = sender.try_send(HostAction::OpenRequest(key.clone()));
                        }),
                    )
                    .py(px(10.))
                    .border_b_1()
                    .border_color(rgb(palette.divider)),
                );
            }
        } else {
            let empty = if id == 88 {
                "No pending reviews.".to_string()
            } else {
                format!("No pending {}.", title.to_lowercase())
            };
            body = body.child(div().text_color(rgb(palette.secondary_ink)).child(empty));
        }
        body = body.children(below);
        div()
            .id(format!("decision-page-{id}"))
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .children(rail)
            .child(
                div()
                    .id("decision-scroll")
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }

    fn guide_detail(&self, step: Guide) -> String {
        let meeting = &self.state.meeting;
        let notes = meeting.notes.as_deref().filter(|notes| {
            let revision = self.state.connection.revision();
            meeting.current(revision)
                && meeting.private_ready(revision, self.state.chat.selected_session.as_deref())
                && meeting.id() == Some(notes.meeting_id.as_str())
        });
        let text = match step.index {
            0 => notes
                .and_then(|item| item.segments.last())
                .map(|segment| segment.text.as_str())
                .unwrap_or("Open a meeting with a transcript."),
            1 => notes
                .and_then(|item| {
                    item.findings
                        .iter()
                        .find(|finding| !finding.segment_ids.is_empty())
                })
                .map(|finding| finding.text.as_str())
                .unwrap_or("Open a meeting with a linked finding."),
            2 if notes.is_some() => "Ask privately in the meeting Session.",
            2 => "Open a meeting to ask a question.",
            3 | 4 => self
                .state
                .chat
                .session
                .as_ref()
                .filter(|session| Some(&session.id) == self.state.chat.selected_session.as_ref())
                .map(|session| session.title.as_str())
                .unwrap_or("Open a Session to explore its history."),
            5 => "Open a Session with a 3D answer.",
            6 => "Use the assembly’s spread control.",
            7 => "Select a part in the 3D viewer.",
            8 => self.voice.status(),
            9 | 10 => {
                return self
                    .live_view()
                    .map(super::live_control::pill_status_copy)
                    .unwrap_or_else(|| "Check Mac access in Live Control.".into());
            }
            _ => notes
                .and_then(|item| item.summary.as_deref())
                .unwrap_or("Open a completed meeting to read its recap."),
        };
        crate::view::safe_text(text)
    }

    fn guide_bar(&self, step: Guide, palette: ShellPalette) -> AnyElement {
        let position = step.index + 1;
        let total = SCENES.len();
        let scene = step.scene();
        let name = entry(scene.screen).map_or("screen", |item| item.label);
        let rail = div()
            .id("tour-progress")
            .role(Role::ProgressIndicator)
            .aria_label("Tour progress")
            .aria_min_numeric_value(1.)
            .aria_max_numeric_value(total as f64)
            .aria_numeric_value(position as f64)
            .aria_value(format!("{position} of {total}"))
            .w(px(66.))
            .h(px(2.))
            .flex_none()
            .rounded_full()
            .bg(rgb(palette.subtle))
            .child(
                div()
                    .h_full()
                    .w(px(66. * position as f32 / total as f32))
                    .rounded_full()
                    .bg(rgb(palette.accent_graphic)),
            );
        div()
            .flex_none()
            .w_full()
            .flex()
            .justify_center()
            .pb(px(12.))
            .child(
                div()
                    .id("tour-bar")
                    .debug_selector(|| "tour-bar".into())
                    .track_focus(&self.guide_focus)
                    .max_w(px(540.))
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .rounded(px(28.))
                    .occlude()
                    .bg(rgb(palette.sheet))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .child(rail)
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.ink))
                                    .child(scene.title),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(rgb(palette.secondary_ink))
                                    .child(self.guide_detail(step)),
                            ),
                    )
                    .child(
                        self.button(
                            "tour-open",
                            "Open",
                            None,
                            HostAction::ScreenIndex(Action::OpenScene(step)),
                        )
                        .aria_label(format!("Open {name}")),
                    )
                    .child(
                        self.icon_chip(
                            "tour-next",
                            "Next scene",
                            icons::Icon::ChevronRight,
                            palette,
                            HostAction::ScreenIndex(Action::NextScene(step)),
                        )
                        .debug_selector(|| "tour-next".into()),
                    )
                    .child(
                        self.icon_chip(
                            "tour-exit",
                            "Exit tour",
                            icons::Icon::Close,
                            palette,
                            HostAction::ScreenIndex(Action::ExitGuide),
                        )
                        .debug_selector(|| "tour-exit".into()),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn screen_review_bar(&self, palette: ShellPalette) -> Option<AnyElement> {
        if let Some(step) = self.screen_index.guide {
            return Some(self.guide_bar(step, palette));
        }
        let generation = self.screen_index.scope_generation;
        let current = self.screen_index.review_at?;
        let item = entry(current)?;
        let is_checked = self.screen_index.is_checked(current);
        let prev = if current > 1 {
            current - 1
        } else {
            TOTAL_SCREENS
        };
        let next = if current < TOTAL_SCREENS {
            current + 1
        } else {
            1
        };
        let tx = self.sender.clone();
        let check_tx = tx.clone();

        Some(
            div()
                .flex_none()
                .w_full()
                .h(px(46.))
                .bg(rgb(palette.sheet))
                .border_t_1()
                .border_color(rgb(palette.divider))
                .px_3()
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("screen-review-bar")
                        .debug_selector(|| "screen-review-bar".into())
                        .w_full()
                        .max_w(px(520.))
                        .h_full()
                        .px_3()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .occlude()
                        .child(self.button(
                            "review-open-index",
                            format!("Screens {current}/{TOTAL_SCREENS}"),
                            None,
                            HostAction::ScreenIndex(Action::OpenIndex),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(palette.ink))
                                .child(
                                    self.team_ops_route
                                        .filter(|_| self.state.page == Page::Team)
                                        .and_then(TeamOpsRoute::subview_label)
                                        .map(|sub| format!("{} ({sub})", item.label))
                                        .unwrap_or_else(|| item.label.to_owned()),
                                ),
                        )
                        .child(if self.screen_index.scope.is_empty() {
                            super::gpui_view::disabled_button(
                                "review-toggle-check".into(),
                                "Not paired",
                                "Sign in and pair this Mac to save checks".into(),
                            )
                        } else {
                            div()
                                .id("review-toggle-check")
                                .role(Role::CheckBox)
                                .aria_label(format!("Check {}", item.label))
                                .px_2()
                                .h(px(26.))
                                .flex()
                                .items_center()
                                .gap_1()
                                .rounded_full()
                                .cursor_pointer()
                                .border_1()
                                .border_color(rgb(if is_checked {
                                    palette.accent_graphic
                                } else {
                                    palette.divider
                                }))
                                .text_size(px(11.))
                                .text_color(rgb(if is_checked {
                                    palette.current_ink
                                } else {
                                    palette.secondary_ink
                                }))
                                .on_click(move |_, _, _| {
                                    let _ = check_tx.try_send(HostAction::ScreenIndex(
                                        Action::ToggleCheck(current, generation),
                                    ));
                                })
                                .when(is_checked, |pill| {
                                    pill.child(icons::icon(
                                        icons::Icon::Check,
                                        10.,
                                        palette.current_ink,
                                    ))
                                })
                                .child(if self.screen_index.save_failed {
                                    "Not saved"
                                } else if is_checked {
                                    "Checked"
                                } else {
                                    "Mark checked"
                                })
                        })
                        .child(self.button(
                            "review-prev",
                            "‹",
                            None,
                            HostAction::ScreenIndex(Action::Step(prev)),
                        ))
                        .child(self.button(
                            "review-next",
                            "›",
                            None,
                            HostAction::ScreenIndex(Action::Step(next)),
                        ))
                        .child(self.icon_chip(
                            "review-end",
                            "End review",
                            icons::Icon::Close,
                            palette,
                            HostAction::ScreenIndex(Action::EndReview),
                        )),
                )
                .into_any_element(),
        )
    }
}

pub(super) fn v3_head(
    kicker: &str,
    title: impl Into<gpui::SharedString>,
    palette: ShellPalette,
) -> gpui::Div {
    column()
        .gap(px(8.))
        .child(
            div()
                .font_family(crate::fonts::MONO_FAMILY)
                .text_size(px(11.))
                .line_height(px(16.))
                .text_color(rgb(palette.secondary_ink))
                .child(kicker.to_uppercase()),
        )
        .child(
            div()
                .text_size(px(28.))
                .line_height(px(34.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette.ink))
                .child(title.into()),
        )
}

fn index_page_for(
    tool: Option<usize>,
    decision: Option<usize>,
    history: bool,
    component_page: Option<usize>,
    sidebar: Option<usize>,
) -> Option<usize> {
    tool.or_else(|| {
        decision.filter(|id| matches!(id, 88..=93) || needs_session_line(*id).is_some())
    })
    .or_else(|| history.then_some(super::decision_history::SCREEN_ID))
    .or_else(|| component_page.filter(|id| super::component_states::SCREENS.contains(id)))
    .or(sidebar)
}

fn needs_session_line(id: usize) -> Option<&'static str> {
    Some(match id {
        94 => "Open a Session to see its decision history.",
        96 => "Open a Session to browse its workspace files.",
        97 => "Open a Session to compare revisions.",
        98 => "Open a Session to restore changes.",
        100 => "Open a Session to open its MCP apps.",
        _ => return None,
    })
}

pub(super) fn page_without_session(id: usize, session: Option<&str>) -> Option<&'static str> {
    needs_session_line(id).filter(|_| session.is_none())
}

fn usage_sidebar(view: crate::usage::View, covered: bool) -> Option<usize> {
    (!covered).then(|| usage_screen(view))
}

fn usage_screen(view: crate::usage::View) -> usize {
    use crate::usage::View;
    match view {
        View::Overview => 117,
        View::Models => 118,
        View::Daily => 119,
        View::Hourly => 120,
        View::Monthly => 121,
        View::Sessions => 122,
        View::Projects => 123,
        View::Stats => 124,
        View::Agents => 125,
        View::Prompts => 126,
        View::Tasks => 127,
        View::Incidents => 128,
        View::Usage => 129,
    }
}

fn asker(state: &crate::ui::State, session: &str) -> String {
    let child = crate::view::visible(&state.team, state.connection.revision()).and_then(|team| {
        team.children
            .iter()
            .find(|child| child.session_id == session)
    });
    if let Some(child) = child {
        let title = crate::view::safe_text(&child.title);
        return match &child.agent {
            Some(agent) => format!("{} \u{b7} {title}", crate::view::safe_text(agent)),
            None => title,
        };
    }
    let listed = match &state.sessions {
        crate::ui::Read::Ready(page) => page.value.items.iter().find(|row| row.id == session),
        _ => None,
    };
    listed
        .or(state.chat.session.as_ref().filter(|row| row.id == session))
        .map_or_else(
            || "Requester not reported".to_owned(),
            |row| crate::view::safe_text(&row.title),
        )
}

fn pending_origin(asker: &str, header: &str, now: u64, created: Option<u64>) -> String {
    format!(
        "{asker} \u{b7} {} \u{b7} {}",
        crate::view::safe_text(header),
        waiting_for(now, created)
    )
}

fn waiting_for(now: u64, created: Option<u64>) -> String {
    const EPOCH_FLOOR: u64 = 1_000_000_000_000;
    let Some(created) = created.filter(|at| *at >= EPOCH_FLOOR && *at <= now) else {
        return "Waiting \u{b7} time not reported".into();
    };
    let seconds = (now - created) / 1000;
    match seconds {
        0..=59 => format!("Waiting \u{b7} {seconds}s"),
        60..=3599 => format!("Waiting \u{b7} {}m {}s", seconds / 60, seconds % 60),
        _ => format!(
            "Waiting \u{b7} {}h {}m",
            seconds / 3600,
            seconds % 3600 / 60
        ),
    }
}

fn request_glyph(kind: &crate::ui::RequestKind) -> super::icons::Icon {
    use crate::ui::{RequestKind as K, ReviewKind as R};
    match kind {
        K::Form(_) | K::Review(R::Form(_)) => super::icons::Icon::Lines,
        K::Guardrail | K::Review(R::Guardrail) => super::icons::Icon::Eye,
        K::Permission { .. } | K::Review(R::Permission { .. }) => super::icons::Icon::Folder,
        K::Review(R::Recovery) => super::icons::Icon::Refresh,
        _ => super::icons::Icon::Help,
    }
}

fn companion_page_for_screen(id: usize) -> Option<crate::companion::Tab> {
    match id {
        96..=100 => Some(crate::companion::Tab::Changes),
        _ => None,
    }
}

fn companion_action_for_screen(id: usize) -> Option<super::companion::Action> {
    match id {
        14 | 15 | 40 | 41 => Some(super::companion::Action::OpenContextScreen(id)),
        16 | 17 => Some(super::companion::Action::OpenUsageScreen(id)),
        21 => Some(super::companion::Action::Show(
            crate::companion::Tab::Changes,
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_team_review_row_names_requester_scope_and_age() {
        let now = 1_700_000_100_000;
        assert_eq!(
            pending_origin("API worker", "Permission", now, Some(now - 90_000)),
            "API worker \u{b7} Permission \u{b7} Waiting \u{b7} 1m 30s"
        );
        assert_eq!(
            pending_origin("API worker", "Permission", now, None),
            "API worker \u{b7} Permission \u{b7} Waiting \u{b7} time not reported"
        );
    }

    #[test]
    fn decision_history_chosen_elsewhere_waits_for_the_chat_session() {
        let mut index = ReviewStore::load(Default::default(), String::new());
        index.request_workspace(super::super::decision_history::SCREEN_ID);
        let mut state = crate::ui::State {
            page: crate::ui::Page::Projects,
            ..Default::default()
        };
        assert_eq!(index.take_workspace(&state), None);
        state.page = crate::ui::Page::Chat;
        assert_eq!(index.take_workspace(&state), None);
        state.connection = crate::ui::Connection {
            phase: crate::ui::ConnectionPhase::Ready {
                revision: 1,
                version: "1".into(),
                pid: 1,
            },
            ..Default::default()
        };
        state.chat.session = Some(crate::ui::SessionRow {
            id: "ses_a".into(),
            title: "Changelog".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        });
        assert_eq!(
            index.take_workspace(&state),
            Some(super::super::decision_history::SCREEN_ID)
        );
        assert_eq!(index.take_workspace(&state), None);
    }

    #[test]
    fn a_page_opened_over_usage_keeps_one_page_list() {
        assert_eq!(
            usage_sidebar(crate::usage::View::Overview, false),
            Some(117)
        );
        assert_eq!(usage_sidebar(crate::usage::View::Overview, true), None);
    }

    #[test]
    fn a_composer_screen_chosen_elsewhere_opens_once_the_chat_page_shows() {
        for id in [34, 35, 36, 37, 38, 44] {
            let mut index = ReviewStore::load(PathBuf::new(), "own".into());
            index.request_workspace(id);
            let mut state = crate::ui::State {
                page: crate::ui::Page::Sessions,
                ..Default::default()
            };
            assert_eq!(index.take_workspace(&state), None);
            state.page = crate::ui::Page::Chat;
            assert_eq!(index.take_workspace(&state), Some(id));
            assert_eq!(index.take_workspace(&state), None);
        }
    }

    #[test]
    fn pages_opened_from_the_index_own_the_window_header() {
        assert_eq!(index_page_for(Some(73), None, false, None, None), Some(73));
        assert_eq!(index_page_for(None, Some(89), false, None, None), Some(89));
        assert_eq!(
            index_page_for(None, None, true, None, None),
            Some(super::super::decision_history::SCREEN_ID)
        );
        assert_eq!(
            index_page_for(None, None, false, Some(130), None),
            Some(130)
        );
        assert_eq!(index_page_for(None, None, false, None, Some(84)), Some(84));
        assert_eq!(index_page_for(None, None, false, None, None), None);
        assert_eq!(index_page_for(None, Some(95), false, None, None), None);
        assert_eq!(entry(73).map(|entry| entry.group), Some("Session tools"));
        assert_eq!(
            entry(84).map(|entry| entry.group),
            Some("Project coordination")
        );
    }

    #[test]
    fn each_usage_view_selects_its_own_sidebar_entry() {
        for view in crate::usage::View::ALL {
            let label = entry(usage_screen(view)).expect("usage screen");
            assert_eq!(label.group, "Usage reports", "{view:?}");
        }
        let ids: std::collections::BTreeSet<_> = crate::usage::View::ALL
            .into_iter()
            .map(usage_screen)
            .collect();
        assert_eq!(ids, (117..=129).collect());
    }

    #[test]
    fn decision_file_and_notification_screens_open_as_full_pages() {
        use crate::companion::Tab;
        for id in 88..=93 {
            assert_eq!(companion_page_for_screen(id), None);
        }
        for id in 96..=100 {
            assert_eq!(companion_page_for_screen(id), Some(Tab::Changes));
        }
        assert_eq!(companion_page_for_screen(21), None);
        assert_eq!(companion_page_for_screen(20), None);
    }

    #[test]
    fn file_destinations_open_inspection_only_and_leave_approvals_separate() {
        use crate::files::Screen;
        for (id, expected) in [
            (20, Screen::ArtifactViewer),
            (22, Screen::CompareRevisions),
            (99, Screen::ArtifactViewer),
            (97, Screen::CompareRevisions),
        ] {
            let screen = file_destination(id).unwrap();
            assert_eq!(screen, expected);
            let reads = crate::gpui_host::files::jump_commands(
                screen,
                5,
                "ses_owner",
                &crate::ui::State::default(),
            );
            assert!(reads.iter().all(|command| !command.is_mutation()));
        }
        for id in [18, 19, 21, 45, 88] {
            assert_eq!(file_destination(id), None);
        }
    }

    #[test]
    fn catalog_contains_all_135_unique_screens_across_19_groups() {
        assert_eq!(GROUPS.len(), 19);
        let all: Vec<&ScreenEntry> = GROUPS.iter().flat_map(|g| g.items.iter()).collect();
        assert_eq!(all.len(), TOTAL_SCREENS);
        let mut ids: Vec<usize> = all.iter().map(|entry| entry.id).collect();
        ids.sort_unstable();
        let expected: Vec<usize> = (1..=TOTAL_SCREENS).collect();
        assert_eq!(ids, expected);
        for item in all {
            assert!(!item.label.trim().is_empty());
            assert_eq!(entry(item.id), Some(item));
        }
        assert_eq!(entry(0), None);
        assert_eq!(entry(136), None);
        assert_eq!(entry(49).map(|item| item.label), Some("Appearance"));
        assert_eq!(entry(63).map(|item| item.label), Some("Account & devices"));
        assert_eq!(entry(64).map(|item| item.label), Some("Start YCoding"));
        assert_eq!(entry(117).map(|item| item.label), Some("Usage overview"));
        assert_eq!(
            entry(135).map(|item| item.label),
            Some("Motion & typography")
        );
    }

    #[test]
    fn office_scope_sanitizes_endpoint_credentials_query_and_fragment() {
        let own = Settings {
            mode: Mode::Own,
            shared_endpoint: Some("https://secret:pass@host:8443/api?token=1#frag".into()),
        };
        assert_eq!(office_scope(&own), "own");

        let shared_default = Settings {
            mode: Mode::Shared,
            shared_endpoint: None,
        };
        assert_eq!(office_scope(&shared_default), "shared:default");

        let shared_clean = Settings {
            mode: Mode::Shared,
            shared_endpoint: Some("https://alice:secret@Example.COM:8443/api?key=abc#top".into()),
        };
        assert_eq!(
            office_scope(&shared_clean),
            "shared:https://example.com:8443/api"
        );
    }

    #[test]
    fn guided_scenes_finish_once_without_touching_the_manual_review() {
        let path = std::env::temp_dir().join(format!("guide-{}", std::process::id()));
        let mut store = ReviewStore::load(path.clone(), String::new());
        store.review_at = Some(135);
        store.toggle_check(23);
        assert!(!path.exists());
        assert_eq!(store.checked_count(), 0);
        store.start_guide();
        let first = store.guide.unwrap();
        for (index, expected) in [24, 24, 26, 2, 3, 18, 18, 18, 56, 58, 33, 27]
            .into_iter()
            .enumerate()
        {
            let scene = store.guide.unwrap();
            assert_eq!(scene.index, index);
            assert_eq!(scene.scene().screen, expected);
            store.advance_guide(scene);
        }
        assert!(store.guide.is_none());
        store.start_guide();
        store.advance_guide(first);
        assert_eq!(store.guide.unwrap().index, 0);
        let current = store.guide.unwrap();
        store.end_guide();
        store.advance_guide(current);
        assert!(store.guide.is_none());
        assert_eq!(store.review_at, Some(135));
        assert_eq!(store.checked_count(), 0);
        assert!(!path.exists());
    }

    #[test]
    fn failed_review_save_keeps_the_last_confirmed_checks_and_can_be_retried() {
        let path = std::env::temp_dir().join(format!("review-failure-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let mut store = ReviewStore::load(path.clone(), "own".into());
        store.toggle_check(19);
        std::fs::remove_dir(&path).unwrap();
        assert!(!store.is_checked(19));
        store.toggle_check(19);
        assert!(ReviewStore::load(path.clone(), "own".into()).is_checked(19));
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        store.clear_all();
        std::fs::remove_dir(&path).unwrap();
        assert!(store.is_checked(19));
    }

    #[test]
    fn manual_review_checks_persist_per_scope_v3_and_never_mark_on_navigation() {
        let dir = std::env::temp_dir().join(format!(
            "ycoding-screen-index-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("screen-review-v3.json");
        std::fs::write(&path, r#"{"checked":[1,2,3]}"#).unwrap();

        let mut store = ReviewStore::load(path.clone(), "own".into());
        assert_eq!(store.checked_count(), 0);
        assert_eq!(store.next_unchecked(), 1);
        store.review_at = Some(1);
        assert_eq!(store.checked_count(), 0);

        store.toggle_check(1);
        store.toggle_check(135);
        assert!(store.is_checked(1));
        assert!(store.is_checked(135));
        assert_eq!(store.checked_count(), 2);

        store.set_scope("shared:https://example.com".into());
        assert_eq!(store.checked_count(), 0);
        assert_eq!(store.review_at, None);
        store.toggle_check(49);
        assert!(store.is_checked(49));
        assert!(!store.is_checked(1));

        let reloaded_own = ReviewStore::load(path.clone(), "own".into());
        assert!(reloaded_own.is_checked(1));
        assert!(reloaded_own.is_checked(135));
        assert!(!reloaded_own.is_checked(49));

        let reloaded_shared = ReviewStore::load(path, "shared:https://example.com".into());
        assert!(reloaded_shared.is_checked(49));
        assert!(!reloaded_shared.is_checked(1));

        let mut cleared = reloaded_shared;
        cleared.clear_all();
        assert_eq!(cleared.checked_count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_filters_by_number_label_and_group_case_insensitively() {
        let dir = std::env::temp_dir().join("ycoding-screen-index-search-unused");
        let mut store = ReviewStore::load(dir, "own".into());
        assert_eq!(store.first_match(), Some(1));

        store.set_query("135".into());
        assert_eq!(store.first_match(), Some(135));
        assert_eq!(
            store
                .filtered_groups()
                .iter()
                .map(|(_, items)| items.len())
                .sum::<usize>(),
            1
        );

        store.set_query("MOTION & TYPO".into());
        assert_eq!(store.first_match(), Some(135));

        store.set_query("usage reports".into());
        assert_eq!(
            store
                .filtered_groups()
                .iter()
                .map(|(_, items)| items.len())
                .sum::<usize>(),
            13
        );

        store.set_query("definitely-no-such-screen".into());
        assert_eq!(store.first_match(), None);
        assert!(store.filtered_groups().is_empty());
    }

    #[test]
    fn session_tool_navigation_waits_for_chat_and_drops_superseded_requests() {
        let mut store = ReviewStore::load(PathBuf::new(), "own".into());
        let mut state = crate::ui::State {
            page: Page::Projects,
            ..Default::default()
        };
        for id in [73, 74, 75, 78, 79, 80] {
            store.request_workspace(id);
            assert_eq!(store.take_workspace(&state), None);
            state.page = Page::Chat;
            assert_eq!(store.take_workspace(&state), Some(id));
            assert_eq!(store.take_workspace(&state), None);
            state.page = Page::Projects;
        }
        store.request_workspace(79);
        store.cancel_workspace();
        state.page = Page::Chat;
        assert_eq!(store.take_workspace(&state), None);
    }

    #[test]
    fn pending_workspace_navigation_is_local_to_the_window_and_consumed_once_after_loading() {
        let mut first = ReviewStore::load(PathBuf::new(), "own".into());
        let mut second = ReviewStore::load(PathBuf::new(), "own".into());
        first.request_workspace(85);
        second.request_workspace(12);
        let mut state = crate::ui::State {
            page: Page::Projects,
            projects: crate::ui::Read::Loading,
            ..Default::default()
        };
        assert_eq!(first.take_workspace(&state), None);
        assert_eq!(second.take_workspace(&state), None);
        state.projects = crate::ui::Read::Failed("Offline".into());
        assert_eq!(first.take_workspace(&state), Some(85));
        assert_eq!(first.take_workspace(&state), None);
        first.request_workspace(7);
        assert_eq!(first.take_workspace(&state), Some(7));
        assert_eq!(first.take_workspace(&state), None);
        state.page = Page::Team;
        assert_eq!(second.take_workspace(&state), Some(12));
        assert_eq!(second.take_workspace(&state), None);
        first.request_workspace(9);
        first.set_scope("shared:another".into());
        assert_eq!(first.take_workspace(&state), None);
    }

    #[test]
    fn shell_detail_waits_for_the_selected_session_on_the_current_connection() {
        use crate::ui::{AtRevision, ConnectionPhase, Read, State, Team};
        let mut store = ReviewStore::load(PathBuf::new(), "own".into());
        let mut state = State {
            page: Page::Team,
            ..Default::default()
        };
        state.connection.phase = ConnectionPhase::Ready {
            revision: 3,
            version: "v5".into(),
            pid: 10,
        };
        state.chat.selected_session = Some("ses_current".into());
        store.request_workspace(12);
        assert_eq!(store.take_workspace(&state), None);
        for (revision, id) in [(3, "ses_other"), (2, "ses_current"), (3, "ses_current")] {
            state.team = Read::Ready(AtRevision {
                revision,
                value: Team {
                    session_id: id.into(),
                    ..Default::default()
                },
            });
            let expected = if revision == 3 && id == "ses_current" {
                Some(12)
            } else {
                None
            };
            assert_eq!(store.take_workspace(&state), expected);
        }
        assert_eq!(store.take_workspace(&state), None);
        store.request_workspace(11);
        state.team = Read::Failed("Unavailable".into());
        assert_eq!(store.take_workspace(&state), Some(11));
    }

    #[test]
    fn team_ops_routes_match_team_hooks_contract() {
        let expected = [
            (7, TeamOpsRoute::Projects, Page::Projects, None),
            (8, TeamOpsRoute::TeamTree, Page::Team, Some("Tree")),
            (9, TeamOpsRoute::Subagents, Page::Team, Some("Subagents")),
            (10, TeamOpsRoute::Shells, Page::Team, Some("Shells")),
            (
                11,
                TeamOpsRoute::AgentDetail,
                Page::Team,
                Some("Subagents · detail"),
            ),
            (
                12,
                TeamOpsRoute::ShellOutput,
                Page::Team,
                Some("Shells · output"),
            ),
            (
                39,
                TeamOpsRoute::MachineFilter,
                Page::Team,
                Some("Tree · machine filter"),
            ),
        ];
        for (id, route, page, label) in expected {
            assert_eq!(TeamOpsRoute::for_screen(id), Some(route));
            assert_eq!(route.page(), page);
            assert_eq!(route.subview_label(), label);
        }
        for non_team in [0, 1, 6, 13, 14, 38, 40, 48, 49, 135] {
            assert_eq!(TeamOpsRoute::for_screen(non_team), None);
        }
    }

    #[test]
    fn management_routes_map_101_through_111_to_management_console_pages() {
        let expected = [
            (101, Some(management::Tab::Status)),
            (102, Some(management::Tab::Providers)),
            (103, Some(management::Tab::Providers)),
            (104, Some(management::Tab::Mcp)),
            (105, Some(management::Tab::AgentsSkills)),
            (106, Some(management::Tab::Plugins)),
            (107, Some(management::Tab::Dots)),
            (108, Some(management::Tab::Browser)),
            (109, Some(management::Tab::RemotePairing)),
            (110, None),
            (111, None),
        ];
        for (id, tab) in expected {
            let page = crate::gpui_host::management_console::Page::from_screen(id);
            assert_eq!(page.map(|page| page.screen_id()), Some(id));
            assert_eq!(page.and_then(|page| page.tab()), tab);
        }
        for other in [0, 68, 100, 112, 135] {
            assert_eq!(
                crate::gpui_host::management_console::Page::from_screen(other),
                None
            );
        }
    }

    #[test]
    fn screen_index_companion_opens_wait_for_chat_transition_and_keep_close_gated() {
        use super::super::companion::{Action, PendingOpen};
        for id in [14, 15, 40, 41, 16, 17, 21] {
            let mut pending = PendingOpen::default();
            let action = companion_action_for_screen(id).expect("companion screen action");
            assert!(!pending.defer_if_awaiting(action.clone()));
            assert!(pending.action().is_none());

            pending.begin_page_intent(Page::Chat, Page::Usage);
            assert!(pending.defer_if_awaiting(action));
            assert!(!pending.defer_if_awaiting(Action::Close));

            let resumed = pending.take_on_chat().expect("queued open on chat arrival");
            match (id, resumed) {
                (14 | 15 | 40 | 41, Action::OpenContextScreen(got)) => assert_eq!(got, id),
                (16 | 17, Action::OpenUsageScreen(got)) => assert_eq!(got, id),
                (21, Action::Show(crate::companion::Tab::Changes)) => {}
                (id, other) => panic!("unexpected action for screen {id}: {}", other_name(&other)),
            }
            assert!(pending.take_on_chat().is_none());
        }
        assert!(companion_action_for_screen(117).is_none());
    }

    fn other_name(action: &super::super::companion::Action) -> &'static str {
        match action {
            super::super::companion::Action::Show(_) => "Show",
            super::super::companion::Action::OpenContextScreen(_) => "OpenContextScreen",
            super::super::companion::Action::OpenUsageScreen(_) => "OpenUsageScreen",
            _ => "Other",
        }
    }

    #[test]
    fn a_decision_says_who_asks_and_how_long_without_inventing_either() {
        let now = 1_765_526_400_000;
        assert_eq!(
            waiting_for(now, Some(now - 134_000)),
            "Waiting \u{b7} 2m 14s"
        );
        assert_eq!(
            waiting_for(now, Some(9)),
            "Waiting \u{b7} time not reported"
        );
        assert_eq!(waiting_for(now, None), "Waiting \u{b7} time not reported");
        assert_eq!(
            asker(&crate::ui::State::default(), "ses_test"),
            "Requester not reported"
        );
    }

    #[test]
    fn without_a_session_a_session_screen_keeps_its_own_page_and_header() {
        for id in [94, 96, 97, 98, 100] {
            let line = page_without_session(id, None).unwrap();
            assert!(line.starts_with("Open a Session to "), "{line}");
            assert_eq!(page_without_session(id, Some("ses_a")), None);
            assert_eq!(index_page_for(None, Some(id), false, None, None), Some(id));
        }
        for id in [91, 92, 93, 95, 99] {
            assert_eq!(page_without_session(id, None), None);
        }
    }
}
