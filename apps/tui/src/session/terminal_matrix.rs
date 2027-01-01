use super::{Action, App, Key, Location, Selection, view};
use crate::{
    atelier::Hotspot,
    testing::{self, Grid},
};
use iocraft::Color;
use std::ops::Range;
use unicode_width::UnicodeWidthStr;

const WIDE: (usize, usize) = (168, 48);
const COMPACT: (usize, usize) = (80, 24);
const SCREENS: [(&str, &str); 157] = [
    ("focus", "Focus"),
    ("board", "Board"),
    ("timeline", "Timeline"),
    ("home", "New session"),
    ("sessions", "Session library"),
    ("projects", "Projects"),
    ("project", "Project overview"),
    ("members", "Project members"),
    ("newproject", "Create project"),
    ("projectsettings", "Project settings"),
    ("spaces", "Workspaces"),
    ("location", "Chat location"),
    ("directory", "Change directory"),
    ("manage", "Manage session"),
    ("archive", "Archived sessions"),
    ("rename", "Rename session"),
    ("fork", "Fork session"),
    ("newfork", "New fork"),
    ("share", "Share session"),
    ("move", "Move session"),
    ("export", "Export transcript"),
    ("find", "Find in conversation"),
    ("message", "Message actions"),
    ("editor", "Draft editor"),
    ("attach", "Attach context"),
    ("mention", "Mention"),
    ("more", "More tools"),
    ("prompt", "Generate prompt"),
    ("suggest", "Suggested reply"),
    ("stash", "Stashed drafts"),
    ("side", "Side chats"),
    ("btw", "Side chat"),
    ("pending", "Pending prompts"),
    ("retry", "Recover draft"),
    ("goal", "Autonomous goal"),
    ("setgoal", "Set autonomous goal"),
    ("terminal", "Session terminal"),
    ("team", "Team & shells"),
    ("tasks", "Running tasks"),
    ("swarm", "Swarm"),
    ("office", "Office"),
    ("subagents", "Subagents"),
    ("agent", "Agent details"),
    ("shells", "Shells"),
    ("shellarchive", "Archived shells"),
    ("shell", "Shell output"),
    ("tool", "Tool details"),
    ("changes", "Captured changes"),
    ("diff", "Compare revisions"),
    ("files", "Files & artifacts"),
    ("artifacts", "Artifacts"),
    ("artifact", "Artifact viewer"),
    ("image", "Image viewer"),
    ("answer", "Interactive answer"),
    ("undo", "Undo changes?"),
    ("reviews", "Pending decisions"),
    ("decisions", "Decision history"),
    ("autonomy", "Autonomy"),
    ("approve", "Allow this edit?"),
    ("guard", "Guardrail review"),
    ("question", "Choose a target"),
    ("form", "Answer form"),
    ("settled", "Decision receipt"),
    ("delete", "Delete session permanently?"),
    ("unlink", "Remove from workspace?"),
    ("remove", "Remove project?"),
    ("discard", "Discard this draft?"),
    ("stop", "Stop this task?"),
    ("restore", "Restore three files?"),
    ("exit", "Leave YCoding?"),
    ("meet", "Meetings"),
    ("live", "Live meeting"),
    ("meetmenu", "Meeting controls"),
    ("source", "Audio source"),
    ("link", "Join meeting"),
    ("transcript", "Live transcript"),
    ("notes", "Meeting notes"),
    ("activity", "Meeting activity"),
    ("speech", "Speech"),
    ("ask", "Ask about meeting"),
    ("end", "End meeting?"),
    ("recaps", "Meeting history"),
    ("recap", "Meeting recap"),
    ("meetingactions", "Review meeting actions"),
    ("voice", "Voice conversation"),
    ("voicemenu", "Voice controls"),
    ("control", "Live control"),
    ("browser", "Isolated browser"),
    ("chrome", "Connect Chrome"),
    ("usage", "Usage"),
    ("cost", "Model costs"),
    ("quota", "Provider quotas"),
    ("incidents", "Incidents"),
    ("incident", "Incident details"),
    ("context", "Context window"),
    ("recall", "Cue & Recall"),
    ("memory", "Session memory"),
    ("summary", "Conversation summary"),
    ("monitor", "Runtime monitor"),
    ("models", "Model picker"),
    ("variants", "Model variant"),
    ("profile", "Model profile"),
    ("providers", "Provider registry"),
    ("agents", "Agent picker"),
    ("skills", "Skills"),
    ("skill", "Skill details"),
    ("sessionSkills", "Session skills"),
    ("mcp", "MCP servers"),
    ("connect", "Connect integration"),
    ("plugins", "Plugins"),
    ("dots", "Dots connection"),
    ("threads", "Dot threads"),
    ("thread", "Dot thread"),
    ("system", "System overview"),
    ("machines", "Machine manager"),
    ("remote", "Remote connection"),
    ("start", "Start YCoding"),
    ("pair", "Pair a device"),
    ("account", "Account & devices"),
    ("signin", "Sign in"),
    ("invite", "Workspace invitation"),
    ("code", "Manual sign-in"),
    ("status", "Connection status"),
    ("debug", "Diagnostics"),
    ("scrap", "Debug log"),
    ("update", "Update YCoding"),
    ("repair", "Runtime recovery"),
    ("settings", "Settings"),
    ("setappearance", "Appearance"),
    ("setworkspace", "Workspace"),
    ("setnotifications", "Notifications"),
    ("setshortcuts", "Keyboard shortcuts"),
    ("setoffice", "Office layout"),
    ("setmodels", "Models & providers"),
    ("setagents", "Agents & skills"),
    ("setvoice", "Voice & audio"),
    ("setmeet", "Meeting defaults"),
    ("setcontrol", "Live control settings"),
    ("setmachine", "Machine & pairing"),
    ("setintegrations", "Integrations"),
    ("setprivacy", "Privacy & permissions"),
    ("setapp", "App & diagnostics"),
    ("setaccount", "Profile & devices"),
    ("themes", "Theme"),
    ("binding", "Edit shortcut"),
    ("help", "Keyboard guide"),
    ("docs", "Documentation"),
    ("components", "Component library"),
    ("buttons", "Actions & feedback"),
    ("inputs", "Inputs & selectors"),
    ("recovery", "Loading & recovery"),
    ("overlays", "Overlays & sheets"),
    ("composers", "Composer states"),
    ("motion", "Type & motion"),
    ("blocks", "Transcript blocks"),
    ("charts", "Signals & charts"),
    ("farewell", "Session closed"),
];

const COLLECTIONS: [(&str, &[&str]); 8] = [
    (
        "buttons",
        &[
            "Primary action",
            "Secondary action",
            "Destructive action",
            "Success",
            "Waiting",
            "Disabled",
            "Error",
        ],
    ),
    (
        "inputs",
        &[
            "Text field",
            "Search",
            "Single selection",
            "Multi-select",
            "Switch",
            "Dropdown",
            "Validation",
        ],
    ),
    (
        "recovery",
        &[
            "Initial load",
            "Empty",
            "Pending",
            "Stale",
            "Interrupted",
            "Offline",
            "Restored",
        ],
    ),
    (
        "overlays",
        &[
            "Command search",
            "Decision",
            "Confirm",
            "Form",
            "Context",
            "Image",
        ],
    ),
    (
        "composers",
        &[
            "Idle",
            "Editing",
            "With file",
            "Queue",
            "Running",
            "Failure",
            "Draft saved",
        ],
    ),
    (
        "motion",
        &[
            "Title",
            "Secondary",
            "Active",
            "Complete",
            "Metadata",
            "Reduced motion",
        ],
    ),
    (
        "blocks",
        &[
            "User",
            "Reply",
            "Tool group",
            "Change",
            "Citation",
            "Agent",
            "Failure",
        ],
    ),
    (
        "charts",
        &[
            "Budget",
            "Waveform",
            "Event line",
            "Work tree",
            "Offline",
            "Time range",
        ],
    ),
];

type Size = (usize, usize);

fn sizes() -> impl Iterator<Item = Size> {
    [80, 95, 110, 118, 119, 128, 140, 166, 220]
        .into_iter()
        .flat_map(|width| {
            [24, 31, 32, 36, 38, 42, 48, 56]
                .into_iter()
                .map(move |height| (width, height))
        })
}

fn home() -> App {
    let mut app = App::new(
        Location {
            directory: std::env::current_dir()
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned(),
            workspace_id: None,
        },
        Selection::Home,
    );
    app.edit(Key::ThemeMode(false), WIDE);
    app
}

fn label(grid: &Grid, row: usize, cols: Range<usize>) -> String {
    grid.row(row)[cols]
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

fn rgb(code: u32) -> Color {
    Color::Rgb {
        r: (code >> 16) as u8,
        g: (code >> 8) as u8,
        b: code as u8,
    }
}

struct Screen {
    grid: Grid,
    hits: Vec<Hotspot>,
    cursor: Option<(u16, u16)>,
    home: bool,
}

impl Screen {
    fn draw(app: &mut App, size: Size, name: &str) -> Self {
        app.set_terminal_width(size.0);
        let frame = view::frame(app, size);
        let hits = app.page_spots.borrow().clone();
        let grid = testing::grid(&frame);
        let (width, height) = size;
        assert_eq!((grid.width, grid.height), size, "{name} at {size:?}");
        if let Some((x, y)) = frame.cursor {
            assert!(
                usize::from(x) < width && usize::from(y) < height,
                "{name} at {size:?}: cursor {x},{y}"
            );
        }
        let mut used = vec![false; width * height];
        for hit in &hits {
            assert!(
                hit.row < height && !hit.cols.is_empty() && hit.cols.end <= width,
                "{name} at {size:?}: hit row {} cols {:?}",
                hit.row,
                hit.cols
            );
            for x in hit.cols.clone() {
                let here = &mut used[hit.row * width + x];
                assert!(
                    !*here,
                    "{name} at {size:?}: overlapping targets at {x},{}",
                    hit.row
                );
                *here = true;
            }
        }
        Self {
            grid,
            hits,
            cursor: frame.cursor,
            home: app.workbench_id() == "home",
        }
    }

    fn has_hit(&self, row: usize, cols: Range<usize>) -> bool {
        self.hits.iter().any(|h| h.row == row && h.cols == cols)
    }

    fn chrome(&self, name: &str) -> Range<usize> {
        let (w, h) = (self.grid.width, self.grid.height);
        let rail = if !self.home && w >= 119 && h >= 32 {
            (w / 5).clamp(25, 39)
        } else {
            0
        };
        let pad = if w > 110 { 4 } else { 2 };
        let body = rail + pad..w - pad;
        let finder = if w >= 110 {
            "F2  All screens"
        } else {
            "F2  Menu"
        };
        let key = body.end - finder.len()..body.end;
        assert_eq!(
            label(&self.grid, 1, key.clone()),
            finder,
            "{name} at {w}×{h}: finder"
        );
        assert!(
            self.has_hit(1, key),
            "{name} at {w}×{h}: F2 hit does not match label"
        );
        assert_eq!(
            label(&self.grid, 2, body.clone()),
            "─".repeat(body.len()),
            "{name} at {w}×{h}: divider"
        );
        assert_eq!(
            self.grid.row(0)[body.start].bg,
            rgb(0x0d0e13),
            "{name} at {w}×{h}: canvas"
        );
        assert_eq!(
            self.grid.row(h - 1)[body.start].bg,
            rgb(0x121319),
            "{name} at {w}×{h}: footer"
        );
        let baseline = label(&self.grid, h - 3, body.clone());
        for expected in ["Approval:", "Sandboxed", "F1 Keys"] {
            assert!(
                baseline.contains(expected),
                "{name} at {w}×{h}: missing {expected} in {baseline}"
            );
        }
        for y in [0, h - 2, h - 1] {
            assert!(
                label(&self.grid, y, body.clone()).trim().is_empty(),
                "{name}: extra chrome on {y}"
            );
        }
        assert!(
            self.hits.iter().all(|h| h.cols.end <= rail
                || (h.cols.start >= body.start
                    && h.cols.end <= body.end
                    && (h.row == 1
                        || h.row == self.grid.height - 3
                        || (4..self.grid.height - 4).contains(&h.row)))),
            "{name} at {w}×{h}: target crosses reserved space"
        );
        if rail == 0 {
            assert_eq!(
                label(&self.grid, 1, body.start..body.start + 2),
                "▚▞",
                "{name} at {w}×{h}: compact mark"
            );
        } else {
            assert_eq!(
                self.grid.row(0)[2].fg,
                rgb(0x67d7a4),
                "{name} at {w}×{h}: mark"
            );
            assert_eq!(
                self.grid.row(0)[rail - 1].bg,
                rgb(0x121319),
                "{name} at {w}×{h}: index"
            );
            assert_eq!(
                self.grid.row(0)[rail].bg,
                rgb(0x0d0e13),
                "{name} at {w}×{h}: index width"
            );
            let mut y = if h >= 44 {
                14
            } else if h >= 36 {
                13
            } else {
                11
            };
            for (i, text) in [
                "Chat",
                "Board",
                "Timeline",
                "Meetings",
                "Sessions",
                "Team & shells",
                "Files & artifacts",
                "Usage",
                "Settings",
            ]
            .into_iter()
            .enumerate()
            {
                if matches!(i, 4 | 8) && h >= 39 {
                    y += 1;
                }
                let text = if i == 6 && rail == 25 {
                    "Files & outputs"
                } else {
                    text
                };
                assert_eq!(
                    label(&self.grid, y, 6..6 + text.len()),
                    text,
                    "{name} at {w}×{h}: index row {y}"
                );
                assert!(
                    self.has_hit(y, 1..rail - 1),
                    "{name} at {w}×{h}: {text} hit"
                );
                y += if h >= 36 { 2 } else { 1 };
            }
        }
        if self.home {
            assert!(label(&self.grid, 1, body.clone()).starts_with("▚▞  YCoding"));
            assert!(!self.grid.rows().iter().any(|r| r.contains("WORKSPACE")));
            assert!(contains_body(
                &self.grid,
                body.clone(),
                "Start a conversation"
            ));
        }
        body
    }

    fn destination(&self, pane: Range<usize>, title: &str) -> bool {
        if title == "New session" {
            return self.home
                && label(&self.grid, 1, pane.clone()).starts_with("▚▞  YCoding")
                && contains_body(&self.grid, pane, "Start a conversation");
        }
        !self.home && label(&self.grid, 1, pane).contains(&format!("/ {title}  "))
    }

    fn selected(&self, title: &str) -> &Hotspot {
        let mut selected = self.hits.iter().filter(|hit| {
            label(&self.grid, hit.row, hit.cols.clone())
                .strip_prefix('▌')
                .is_some_and(|row| row.trim_start().starts_with(&format!("{title}  ")))
        });
        let first = selected.next().unwrap_or_else(|| {
            panic!(
                "finder should select {title} at {}×{}: {}",
                self.grid.width,
                self.grid.height,
                self.grid.rows().join("\n")
            )
        });
        assert!(selected.next().is_none(), "duplicate selection: {title}");
        first
    }
}

fn click(app: &mut App, size: Size, col: usize, row: usize) -> Action {
    assert!(matches!(
        app.edit(Key::MouseDown { row, col }, size),
        Action::None
    ));
    app.edit(Key::Click { row, col }, size)
}

#[test]
fn landing_reserves_the_measured_pane_at_both_edges_of_the_index_breakpoint() {
    let mut app = home();
    for (size, pane) in [
        (WIDE, 4..164),
        (COMPACT, 2..78),
        ((118, 32), 4..114),
        ((119, 31), 4..115),
        ((119, 32), 4..115),
        ((195, 48), 4..191),
    ] {
        let screen = Screen::draw(&mut app, size, "home");
        assert_eq!(screen.chrome("home"), pane);
        let heading = "Start a conversation";
        let x = pane.start + (pane.len() - heading.len()) / 2;
        assert!(
            (4..size.1 - 4).any(|row| label(&screen.grid, row, x..x + heading.len()) == heading),
            "{size:?}: centered heading at {x}"
        );
        let rows = screen.grid.rows();
        for forbidden in [
            "Explain this repo",
            "Fix failing tests",
            "Review my diff",
            "Find a regression",
            "Session deletion",
            "cooking",
            "Synchronizing session",
        ] {
            assert!(
                !rows.iter().any(|r| r.contains(forbidden)),
                "{size:?}: {forbidden}"
            );
        }
    }
}

#[test]
fn finder_owns_hit_cells_on_resize_and_pointer_and_keyboard_agree() {
    let mut app = home();
    Screen::draw(&mut app, WIDE, "home");
    app.edit(Key::Function(2, false), WIDE);
    for (size, x, y, width, n) in [
        (WIDE, 41, 14, 85, 24),
        (COMPACT, 4, 8, 72, 12),
        ((119, 32), 17, 8, 85, 20),
    ] {
        let pop = Screen::draw(&mut app, size, "finder");
        assert_eq!(
            label(&pop.grid, y - 5, x + 2..x + 13),
            "ALL SCREENS",
            "{size:?}"
        );
        assert_eq!(
            pop.hits.len(),
            n,
            "{size:?}: only visible results may own input"
        );
        for (offset, (_, title)) in SCREENS[..n].iter().enumerate() {
            assert!(pop.has_hit(y + offset, x..x + width), "{size:?}: {title}");
            assert_eq!(
                label(&pop.grid, y + offset, x + 2..x + 2 + title.len()),
                *title
            );
        }
        assert_eq!(pop.grid.row(y)[x].symbol(), "▌");
        assert_eq!(pop.grid.row(y)[x].fg, rgb(0x73e3bd));
        assert_eq!(pop.grid.row(y)[x].bg, rgb(0x262835));
        assert_eq!(pop.grid.row(y)[x + 2].fg, rgb(0x73e3bd));
        assert!(pop.grid.row(y)[x + 2].bold);
    }
    let size = (119, 32);
    app.edit(Key::PageDown, size);
    Screen::draw(&mut app, size, "page down").selected("Archived sessions");
    app.edit(Key::PageUp, size);
    app.edit(
        Key::Wheel {
            row: 8,
            col: 19,
            up: false,
        },
        size,
    );
    Screen::draw(&mut app, size, "wheel").selected("Board");
    app.edit(Key::Escape, size);
    let home = Screen::draw(&mut app, COMPACT, "back");
    home.chrome("back");
    click(&mut app, COMPACT, 77, 1);
    Screen::draw(&mut app, COMPACT, "click menu").selected("Focus");
    click(&mut app, COMPACT, 4, 11);
    let page = Screen::draw(&mut app, COMPACT, "New session");
    assert!(page.destination(page.chrome("home"), "New session"));
    assert!(!page.grid.rows().join("\n").contains("ALL SCREENS"));
}

#[test]
fn search_closes_before_the_editor_and_keeps_the_cursor_and_unicode_draft() {
    let mut app = home();
    Screen::draw(&mut app, WIDE, "home");
    assert!(matches!(click(&mut app, WIDE, 35, 28), Action::None));
    let before = Screen::draw(&mut app, WIDE, "compose")
        .cursor
        .expect("active editor");
    let draft = "ไทย e\u{301}界 /: ?";
    app.edit(Key::Paste(draft.into()), WIDE);
    let edited = Screen::draw(&mut app, WIDE, "paste");
    let after = edited.cursor.expect("draft cursor");
    assert_eq!(after, (before.0 + draft.width() as u16, before.1));
    assert!(edited.grid.rows()[after.1 as usize].contains(draft));
    app.edit(Key::Ctrl('p'), WIDE);
    for c in "no-result-zxq986".chars() {
        app.edit(Key::Char(c), WIDE);
    }
    let empty = Screen::draw(&mut app, WIDE, "no results");
    assert!(empty.hits.is_empty());
    assert!(
        empty
            .grid
            .rows()
            .join("\n")
            .contains("No match. Try a shorter name.")
    );
    assert!(matches!(app.edit(Key::Enter, WIDE), Action::None));
    app.edit(Key::Escape, WIDE);
    assert_eq!(
        Screen::draw(&mut app, WIDE, "editor restored").cursor,
        Some(after)
    );
    app.edit(Key::Escape, WIDE);
    let kept = Screen::draw(&mut app, WIDE, "draft retained");
    assert_eq!(kept.cursor, None);
    assert!(kept.grid.rows().iter().any(|r| r.contains(draft)));
}

fn choose(app: &mut App, size: Size, index: usize, pointer: bool) {
    let (id, title) = SCREENS[index];
    app.set_terminal_width(size.0);
    assert!(
        matches!(app.edit(Key::Function(2, false), size), Action::None),
        "{id}: F2 must not submit an operation"
    );
    for _ in 0..index / 14 {
        assert!(matches!(app.edit(Key::PageDown, size), Action::None));
    }
    for _ in 0..index % 14 {
        assert!(matches!(app.edit(Key::Down, size), Action::None));
    }
    let pop = Screen::draw(app, size, id);
    let row = pop.selected(title);
    let result = if pointer {
        click(app, size, row.cols.end - 1, row.row)
    } else {
        app.edit(Key::Enter, size)
    };
    entry_is_safe(id, result);
}

fn entry_is_safe(id: &str, result: Action) {
    assert!(
        !matches!(
            result,
            Action::Quit
                | Action::Retire(_)
                | Action::StartVoice
                | Action::StartVoiceAudition
                | Action::Create(_)
                | Action::Send(_)
                | Action::Control(..)
                | Action::MemberExecution(..)
                | Action::ProjectWrite(_)
                | Action::InlineProjectWrite(_)
                | Action::WorkspaceWrite(..)
                | Action::McpToggle(..)
                | Action::McpAdd(..)
                | Action::AntigravityLogin
                | Action::OpenUrl(_)
                | Action::MeetingExport(..)
                | Action::Editor
                | Action::Manage(
                    crate::switcher::Op::Archive(_)
                        | crate::switcher::Op::RemoveWorkspace(_)
                        | crate::switcher::Op::Unarchive(_)
                        | crate::switcher::Op::Pin(_)
                        | crate::switcher::Op::Unpin(_)
                        | crate::switcher::Op::Delete(_)
                        | crate::switcher::Op::Rename(..)
                )
                | Action::Suspend
        ),
        "{id}: entry attempted an operation requiring a separate choice"
    );
}

fn contains_body(grid: &Grid, pane: Range<usize>, text: &str) -> bool {
    (4..grid.height - 4).any(|y| label(grid, y, pane.clone()).contains(text))
}

fn record_hit_geometry(index: usize, output: &std::path::Path) {
    let (id, title) = SCREENS[index];
    let mut views = Vec::new();
    for size in [WIDE, COMPACT] {
        let mut app = home();
        choose(&mut app, size, index, true);
        let page = Screen::draw(&mut app, size, id);
        let pane = page.chrome(id);
        let text = label(&page.grid, 1, pane.clone());
        let visible = if index < 3 { "Session library" } else { title };
        assert!(
            page.destination(pane.clone(), visible),
            "{id} {size:?}: {text}"
        );
        let hits = page
            .hits
            .iter()
            .map(|hit| {
                let button = page
                    .hits
                    .iter()
                    .position(|other| hit.intent == other.intent)
                    .unwrap();
                serde_json::json!({
                    "action":button,"row":hit.row,"start":hit.cols.start,"end":hit.cols.end,
                })
            })
            .collect::<Vec<_>>();
        let caption = if size == WIDE {
            "F2  All screens"
        } else {
            "F2  Menu"
        };
        let start = pane.end - caption.len();
        assert!(matches!(click(&mut app, size, start, 1), Action::None));
        let finder = Screen::draw(&mut app, size, id);
        assert!(finder.grid.rows().iter().any(|r| r.contains("ALL SCREENS")));
        let targets = finder
            .hits
            .iter()
            .map(|h| serde_json::json!([h.cols.start, h.row, h.cols.end]))
            .collect::<Vec<_>>();
        assert!(matches!(app.edit(Key::Escape, size), Action::None));
        let closed = Screen::draw(&mut app, size, id);
        assert_eq!(label(&closed.grid, 1, pane.clone()), text);
        assert_eq!(
            closed.hits, page.hits,
            "{id}: dismissing Finder changed active hits"
        );
        assert!(app.id.is_none() && app.draft.text().is_empty());
        views.push(serde_json::json!({
            "id":id,"header":visible,"viewport":size,"hits":hits,"cursor":page.cursor,
            "finder":targets,"click":[start,1],"restored":true,
        }));
    }
    use std::io::Write as _;
    let bytes = serde_json::to_vec(&views).unwrap();
    std::fs::File::create_new(output.join(format!("{id}.json")))
        .unwrap()
        .write_all(&bytes)
        .unwrap();
    let hash = ring::digest::digest(&ring::digest::SHA256, &bytes);
    eprintln!("terminal hit data {id} {hash:?}");
}

#[test]
fn every_destination_opens_from_the_finder_at_all_11304_initial_sizes() {
    let mut checked = 0;
    let output = std::env::var_os("YCODING_TUI_MATRIX").map(std::path::PathBuf::from);
    if let Some(output) = &output {
        assert!(output.is_absolute());
        assert_eq!(
            output.parent().unwrap().canonicalize().unwrap(),
            output.parent().unwrap()
        );
        std::fs::create_dir(output).unwrap();
    }
    for (i, (id, title)) in SCREENS.iter().enumerate() {
        for (n, size) in sizes().enumerate() {
            let mut app = home();
            choose(&mut app, size, i, n % 2 == 1);
            let page = Screen::draw(&mut app, size, id);
            let pane = page.chrome(id);
            let head = label(&page.grid, 1, pane.clone());
            let title = if i < 3 {
                assert!(
                    contains_body(&page.grid, pane.clone(), "Choose a Session"),
                    "{id} at {size:?}: no instruction to choose a Session"
                );
                "Session library"
            } else {
                *title
            };
            assert!(
                page.destination(pane.clone(), title),
                "{id} at {size:?}: {head:?}"
            );
            assert!(
                (4..size.1 - 4).any(|y| page.grid.row(y)[pane.clone()]
                    .iter()
                    .any(|c| c.symbol().chars().any(char::is_alphanumeric))),
                "{id} at {size:?}: page has no readable body"
            );
            assert!(
                !contains_body(&page.grid, pane.clone(), "ALL SCREENS"),
                "{id} at {size:?}: finder is still open"
            );
            if let Some((_, items)) = COLLECTIONS.iter().find(|(name, _)| name == id) {
                for item in *items {
                    assert!(
                        contains_body(&page.grid, pane.clone(), item),
                        "{id} at {size:?}: {item} missing"
                    );
                }
            }
            checked += 1;
        }
        if let Some(output) = &output {
            record_hit_geometry(i, output);
        }
        eprintln!("{id}: 72 initial layouts");
    }
    assert_eq!(checked, 11304);
}

#[test]
fn session_views_without_a_session_open_the_library_instead_of_sample_history() {
    for (index, (name, _)) in SCREENS[..3].iter().enumerate() {
        for size in [COMPACT, WIDE] {
            let mut app = home();
            choose(&mut app, size, index, false);
            let screen = Screen::draw(&mut app, size, name);
            let pane = screen.chrome(name);
            let body = (4..size.1 - 4)
                .map(|row| label(&screen.grid, row, pane.clone()))
                .collect::<Vec<_>>()
                .join("\n")
                .to_lowercase();
            assert!(
                screen.grid.rows()[1].contains("Session library"),
                "{name}: expected Session picker"
            );
            assert!(
                body.contains("choose a session"),
                "{name}: missing picker instruction"
            );
            assert!(
                !body.contains("session deletion")
                    && !body.contains("lifecycle.rs")
                    && !body.contains("$12.04")
            );
            app.edit(Key::Escape, size);
            let back = Screen::draw(&mut app, size, "dismiss picker");
            assert!(
                back.destination(back.chrome("home"), "New session"),
                "{name}: cancel must restore Home"
            );
        }
    }
}

#[test]
fn library_tabs_keep_archives_and_removals_separate_at_both_widths() {
    for size in [COMPACT, WIDE] {
        let mut app = home();
        choose(&mut app, size, 4, false);
        let first = Screen::draw(&mut app, size, "Session library");
        assert!(first.grid.rows()[1].contains("/ Session library  "));
        assert!(!contains_body(
            &first.grid,
            first.chrome("sessions"),
            "Choose a Session"
        ));
        for (key, title) in [
            (Key::Tab, "Archived sessions"),
            (Key::Tab, "Removed sessions"),
            (Key::BackTab, "Archived sessions"),
            (Key::BackTab, "Session library"),
        ] {
            let action = app.edit(key, size);
            assert!(
                !matches!(
                    action,
                    Action::Manage(
                        crate::switcher::Op::Delete(_)
                            | crate::switcher::Op::Archive(_)
                            | crate::switcher::Op::RemoveWorkspace(_)
                            | crate::switcher::Op::Unarchive(_)
                    )
                ),
                "{title}: changing tab mutated a Session"
            );
            let tab = Screen::draw(&mut app, size, title);
            let header = label(&tab.grid, 1, tab.chrome(title));
            assert!(
                header.contains(&format!("/ {title}  ")),
                "{title} at {size:?}: {header}"
            );
        }
    }
}

#[test]
fn an_offline_send_reserves_the_new_line_once_above_the_composer_at_all_72_sizes() {
    let mut checked = 0;
    for size in sizes() {
        let mut app = home();
        app.set_terminal_width(size.0);
        let text = "First line ไทย";
        for key in std::iter::once(Key::Char('i')).chain(text.chars().map(Key::Char)) {
            assert!(matches!(app.edit(key, size), Action::None));
        }
        let displayed = Screen::draw(&mut app, size, "draft");
        assert!(
            displayed.grid.rows().join("\n").contains(text),
            "{size:?}: unsent text missing"
        );
        let Action::Create(Some(prompt)) = app.edit(Key::Enter, size) else {
            panic!("{size:?}: no new conversation requested")
        };
        assert_eq!(
            prompt.text, text,
            "{size:?}: edit trigger was delivered as text"
        );
        let after = Screen::draw(&mut app, size, "submitted");
        let rows = after.grid.rows();
        let y = rows
            .iter()
            .position(|line| line.contains(text))
            .unwrap_or_else(|| panic!("{size:?}: no sent line"));
        assert_eq!(
            rows.join("\n").matches(text).count(),
            1,
            "{size:?}: duplicate sent line"
        );
        assert!(
            y >= 4 && y < size.1 - 9,
            "{size:?}: sent line hidden by composer at {y}"
        );
        assert!(
            rows[size.1 - 6].contains("+ Attach"),
            "{size:?}: composer tools moved after send"
        );
        checked += 1;
    }
    assert_eq!(checked, 72);
}

#[test]
fn aliases_for_the_finder_and_help_reach_the_same_screen() {
    for size in [WIDE, COMPACT] {
        for key in [
            Key::Function(2, false),
            Key::Ctrl('p'),
            Key::Char('/'),
            Key::Char(':'),
        ] {
            let mut app = home();
            Screen::draw(&mut app, size, "home");
            assert!(matches!(app.edit(key, size), Action::None));
            for c in "loading & recovery".chars() {
                assert!(matches!(app.edit(Key::Char(c), size), Action::None));
            }
            Screen::draw(&mut app, size, "finder").selected("Loading & recovery");
            app.edit(Key::Enter, size);
            let collection = Screen::draw(&mut app, size, "collection");
            assert!(collection.grid.rows()[1].contains("Loading & recovery"));
            assert!(!collection.grid.rows().join("\n").contains("ALL SCREENS"));
        }
        for help in [Key::Function(1, false), Key::Char('?')] {
            let mut app = home();
            Screen::draw(&mut app, size, "home");
            app.edit(help, size);
            let guide = Screen::draw(&mut app, size, "help");
            assert!(guide.grid.rows()[1].contains("Keyboard guide"));
            app.edit(Key::Escape, size);
            let restored = Screen::draw(&mut app, size, "back");
            assert!(restored.destination(restored.chrome("home"), "New session"));
        }
    }
}

#[test]
fn live_session_destinations_keep_the_visible_finder_and_return_to_chat() {
    let mut failures = Vec::new();
    let mut checked = 0;
    for (id, title) in SCREENS {
        if matches!(id, "focus" | "home") {
            continue;
        }
        let mut app = crate::browse::sample();
        app.online = true;
        app.fresh = true;
        let session = app.id.clone();
        assert!(session.is_some());
        app.draft.insert("draft stays here");
        app.sheets.parked = true;
        let draft = app.draft.text();
        entry_is_safe(id, app.show_destination(id));
        for (size, first, last) in [(WIDE, 149, 163), (COMPACT, 70, 77)] {
            app.set_terminal_width(size.0);
            let grid = testing::grid(&view::frame(&app, size));
            checked += 1;
            if id == "team" {
                let overlay = grid.rows().join("\n");
                for label in [
                    "Team & shells",
                    "Esc Close",
                    "Active ",
                    "Finished ",
                    "Find a task",
                    "Details",
                ] {
                    assert!(overlay.contains(label), "{id} {size:?} no {label}");
                }
                for col in [first, last] {
                    assert!(matches!(click(&mut app, size, col, 1), Action::None));
                    assert!(!app.finder_open());
                    assert_eq!(app.id, session);
                    assert_eq!(app.draft.text(), draft);
                    if size == WIDE {
                        assert!(!app.inspecting(), "outside the sheet");
                        assert_eq!(app.workbench_id(), "focus");
                        entry_is_safe(id, app.show_destination(id));
                    } else {
                        assert!(app.inspecting(), "blank padding inside the sheet");
                    }
                }
                continue;
            }
            if !grid.rows()[1].contains(&format!("/ {title}  ")) {
                failures.push((id, size, "title"));
                continue;
            }
            for col in [first, last] {
                if !matches!(click(&mut app, size, col, 1), Action::None) || !app.finder_open() {
                    failures.push((id, size, "finder"));
                    break;
                }
                assert!(
                    testing::grid(&view::frame(&app, size))
                        .rows()
                        .iter()
                        .any(|s| s.contains("157 / 157"))
                );
                assert!(matches!(app.edit(Key::Escape, size), Action::None));
                assert!(!app.finder_open());
                assert_eq!(app.workbench_id(), id);
            }
        }
        app.set_terminal_width(WIDE.0);
        if id == "team" {
            assert!(matches!(app.edit(Key::Escape, WIDE), Action::None));
            assert!(!app.inspecting());
            for col in [149, 163] {
                assert!(matches!(click(&mut app, WIDE, col, 1), Action::None));
                assert!(app.finder_open());
                assert!(matches!(app.edit(Key::Escape, WIDE), Action::None));
            }
        }
        if !matches!(app.edit(Key::Function(3, false), WIDE), Action::None)
            || app.workbench_id() != "focus"
        {
            failures.push((id, WIDE, "F3"));
        }
        assert_eq!(app.id, session, "{id}");
        assert_eq!(app.draft.text(), draft, "{id}");
    }
    assert_eq!(checked, 310);
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn archived_and_removed_library_tabs_do_not_show_active_pins_or_open_them() {
    let mut app = home();
    app.list = vec![
        serde_json::json!({"id":"ses_pin","title":"Restored chat","time":{"pinned":12,"updated":10}}),
    ];
    choose(&mut app, WIDE, 4, false);
    for visible in [true, false, false, true] {
        let screen = Screen::draw(&mut app, WIDE, "library");
        assert_eq!(
            screen
                .grid
                .rows()
                .iter()
                .any(|s| s.contains("Restored chat")),
            visible
        );
        assert_eq!(
            screen.hits.iter().any(
                |hit| matches!(&hit.intent,crate::atelier::Intent::Switch(id) if id=="ses_pin")
            ),
            visible
        );
        entry_is_safe("library", app.edit(Key::Tab, WIDE));
    }
    assert_eq!(app.list[0]["time"]["pinned"], 12);
}
