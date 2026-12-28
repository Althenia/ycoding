use std::{collections::BTreeMap, fs, path::PathBuf};

use crate::{
    keyboard::SHORTCUTS,
    management::Tab,
    palette::{self, Group},
    slash::BUILT_IN_SLASH_COMMANDS,
    ui::Page,
    workbench::PanelId,
};

const INVENTORY: &str = "SURFACES.md";
const START: &str = "<!-- inventory:start -->";
const END: &str = "<!-- inventory:end -->";
const HEADER: &str = "| ID | Kind | Owner | States | Shared components | Before | After | Verification |\n| --- | --- | --- | --- | --- | --- | --- | --- |";
const UNRECORDED: &str = "TODO";
const COMPONENT_SOURCES: [&str; 5] = [
    "src/gpui_view.rs",
    "src/gpui_view/desk.rs",
    "src/gpui_host/shell.rs",
    "src/gpui_host/icons.rs",
    "src/gpui_host/motion.rs",
];
const WINDOW_SOURCES: [&str; 2] = ["src/gpui_host.rs", "src/gpui_host/meeting.rs"];

struct Entry {
    id: String,
    kind: &'static str,
    owner: String,
}

fn crate_file(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path)
}

fn production(path: &str) -> String {
    let text = fs::read_to_string(crate_file(path)).unwrap_or_else(|_| panic!("read {path}"));
    let mut source = String::with_capacity(text.len());
    let mut lines = text.split_inclusive('\n');
    while let Some(line) = lines.next() {
        if matches!(
            line.trim_end(),
            "#[cfg(test)]"
                | "#[cfg(feature = \"visual-fixture\")]"
                | "#[cfg(any(test, feature = \"visual-fixture\"))]"
        ) {
            for item in lines.by_ref() {
                if item.starts_with('}')
                    || (!item.starts_with(char::is_whitespace) && item.trim_end().ends_with(';'))
                {
                    break;
                }
            }
        } else {
            source.push_str(line);
        }
    }
    source
}

fn quoted(line: &str) -> Option<&str> {
    let start = line.find('"')? + 1;
    let end = start + line[start..].find('"')?;
    Some(&line[start..end])
}

fn enum_variants(path: &str, declaration: &str) -> Vec<String> {
    production(path)
        .split_once(declaration)
        .unwrap_or_else(|| panic!("{path} declares {declaration}"))
        .1
        .lines()
        .take_while(|line| !line.starts_with('}'))
        .map(|line| line.trim().trim_end_matches(','))
        .filter(|name| !name.is_empty() && !name.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

fn design_surfaces(heading: &str) -> Vec<String> {
    let design = production("DESIGN.md");
    let section = design
        .split_once(&format!("\n## {heading}\n"))
        .unwrap_or_else(|| panic!("DESIGN.md has {heading}"))
        .1;
    section
        .split("\n## ")
        .next()
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.strip_prefix("| "))
        .filter_map(|line| line.split(" |").next())
        .filter(|name| *name != "Surface" && !name.starts_with("---"))
        .map(str::to_owned)
        .collect()
}

fn registered() -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut push = |kind: &'static str, id: String, owner: &str| {
        let id = format!("{kind}:{id}");
        if entries.iter().all(|entry: &Entry| entry.id != id) {
            entries.push(Entry {
                id,
                kind,
                owner: format!("`{owner}`"),
            });
        }
    };
    for page in enum_variants("src/ui.rs", "pub enum Page {\n") {
        push("page", page, "src/ui.rs");
    }
    for surface in design_surfaces("Native AppKit surface") {
        push("surface", surface, "DESIGN.md");
    }
    for surface in design_surfaces("Components") {
        push("surface", surface, "DESIGN.md");
    }
    for tab in Tab::ALL {
        push("settings", tab.label().to_owned(), "src/management.rs");
    }
    for section in production("src/gpui_host/panels.rs")
        .split("settings_section(")
        .skip(1)
        .filter_map(|call| call.trim_start().strip_prefix('"')?.split('"').next())
    {
        push("settings", section.to_owned(), "src/gpui_host/panels.rs");
    }
    for source in [
        "src/gpui_host/command_sheet.rs",
        "src/gpui_host/shell.rs",
        "src/gpui_host/interaction.rs",
        "src/gpui_host/panels.rs",
        "src/gpui_host/session_tools.rs",
        "src/gpui_view/artifact_viewer.rs",
    ] {
        let text = production(source);
        let lines: Vec<&str> = text.lines().collect();
        for (at, line) in lines.iter().enumerate() {
            if !line.contains(".role(Role::Dialog)") {
                continue;
            }
            let label = lines
                .get(at + 1)
                .filter(|next| next.contains(".aria_label(\""))
                .and_then(|next| quoted(next))
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    source
                        .rsplit('/')
                        .next()
                        .unwrap_or(source)
                        .trim_end_matches(".rs")
                        .to_owned()
                });
            push("modal", label, source);
        }
    }
    for source in WINDOW_SOURCES {
        for opened in production(source).split("open_window(").skip(1) {
            let title = opened
                .lines()
                .find(|line| line.contains("title: Some(\""))
                .and_then(quoted)
                .unwrap_or_else(|| panic!("{source} opens a window without a title"));
            push("window", title.to_owned(), source);
        }
    }
    for group in Group::ORDER {
        push(
            "command",
            format!("palette/{}", group.label()),
            "src/palette.rs",
        );
    }
    let owner = palette::Owner {
        session_id: Some("ses_inventory".into()),
        can_send_to_parent: true,
        interactions: Vec::new(),
        gates: Vec::new(),
    };
    let context = palette::Context {
        page: Page::Chat,
        selected_session: Some("ses_inventory"),
        sessions: &[],
        owner: Some(&owner),
        theme: "system",
        animations: true,
        switcher_open: false,
        chords: &|_| None,
    };
    for action in palette::actions(&context) {
        push(
            "command",
            format!("palette:{}", action.id),
            "src/palette.rs",
        );
    }
    for command in BUILT_IN_SLASH_COMMANDS {
        push("command", format!("/{}", command.name), "src/slash.rs");
    }
    for shortcut in SHORTCUTS {
        push("shortcut", shortcut.label.to_owned(), "src/keyboard.rs");
    }
    for panel in PanelId::ALL {
        push("panel", panel.label().to_owned(), "src/workbench.rs");
    }
    for icon in enum_variants("src/gpui_host/icons.rs", "pub(crate) enum Icon {\n") {
        push("icon", icon, "src/gpui_host/icons.rs");
    }
    for source in COMPONENT_SOURCES {
        let text = production(source);
        for signature in text.split("\npub(").skip(1) {
            let Some(signature) = signature
                .split_once(") fn ")
                .filter(|(visibility, _)| matches!(*visibility, "crate" | "super"))
                .map(|(_, rest)| rest.split('{').next().unwrap_or_default())
            else {
                continue;
            };
            let returns = signature.rsplit("->").next().unwrap_or_default().trim();
            let element = signature.contains("->")
                && ["Div", "Stateful<Div>", "AnyElement", "impl IntoElement"]
                    .iter()
                    .any(|kind| returns.starts_with(kind));
            if element {
                let name = signature
                    .split(['(', '<'])
                    .next()
                    .unwrap_or_default()
                    .trim();
                push("component", name.to_owned(), source);
            }
        }
    }
    entries
}

fn defaults(entry: &Entry) -> [String; 5] {
    let shared = |states: &str, components: &str, scene: &str, check: &str| {
        [states, components, scene, scene, check].map(str::to_owned)
    };
    match entry.kind {
        "command" if entry.id.starts_with("command:palette:workbench-") => shared(
            "listed, matched, applied, unavailable without a Session",
            "command sheet rows, workbench panel frame",
            "`atelier-palette`, `--workbench-journey`",
            "`workbench_tests`, `tests/gpui_workspace.rs`",
        ),
        "panel" => shared(
            "docked left, right or bottom, floating, collapsed, expanded, resizing, closed (D107)",
            "workbench panel header, layout menu, drop preview",
            "`atelier-default`, `--workbench-journey`",
            "`workbench_tests`, `tests/gpui_workspace.rs`",
        ),
        "command" => shared(
            "listed, matched, selected, unavailable",
            "command sheet rows",
            "`atelier-palette`, `atelier-slash`",
            "`tests/slash_commands.rs`, `command_palette_tests`",
        ),
        "shortcut" => shared(
            "assigned, unassigned, conflicting",
            "shortcut field",
            "`atelier-settings`",
            "`tests/keyboard_shortcuts.rs`",
        ),
        "icon" => shared(
            "rest, hover, focus, pressed, disabled",
            "icon action",
            "`atelier-default`",
            "review-only native capture",
        ),
        _ => [UNRECORDED; 5].map(str::to_owned),
    }
}

fn read_rows() -> (String, BTreeMap<String, Vec<String>>, String) {
    let text = fs::read_to_string(crate_file(INVENTORY)).expect("apps/desktop/SURFACES.md");
    let (head, rest) = text.split_once(START).expect("inventory start marker");
    let (table, tail) = rest.split_once(END).expect("inventory end marker");
    let rows = table
        .lines()
        .filter(|line| line.starts_with("| `"))
        .map(|line| {
            let cells: Vec<String> = line
                .trim_matches('|')
                .split(" | ")
                .map(|cell| cell.trim().to_owned())
                .collect();
            (cells[0].trim_matches('`').to_owned(), cells)
        })
        .collect();
    (head.to_owned(), rows, tail.to_owned())
}

#[test]
fn every_registered_surface_and_component_is_listed_in_the_inventory() {
    let entries = registered();
    let (head, rows, tail) = read_rows();
    if std::env::var_os("YCODING_WRITE_SURFACES").is_some() {
        let mut table = String::from(HEADER);
        for entry in &entries {
            let recorded = rows.get(&entry.id).filter(|cells| cells.len() == 8);
            let manual = recorded.map_or_else(
                || defaults(entry),
                |cells| std::array::from_fn(|at| cells[at + 3].clone()),
            );
            table.push_str(&format!(
                "\n| `{}` | {} | {} | {} |",
                entry.id,
                entry.kind,
                entry.owner,
                manual.join(" | ")
            ));
        }
        fs::write(
            crate_file(INVENTORY),
            format!("{head}{START}\n{table}\n{END}{tail}"),
        )
        .expect("write inventory");
        return;
    }
    let unlisted: Vec<&str> = entries
        .iter()
        .map(|entry| entry.id.as_str())
        .filter(|id| !rows.contains_key(*id))
        .collect();
    assert!(
        unlisted.is_empty(),
        "unlisted surfaces; run with YCODING_WRITE_SURFACES=1 and record them: {unlisted:?}"
    );
    let stale: Vec<&String> = rows
        .keys()
        .filter(|id| !entries.iter().any(|entry| &entry.id == *id))
        .collect();
    assert!(
        stale.is_empty(),
        "inventory rows without a registry entry: {stale:?}"
    );
    let unrecorded: Vec<&String> = rows
        .iter()
        .filter(|(_, cells)| {
            cells.len() != 8
                || cells
                    .iter()
                    .any(|cell| cell.is_empty() || cell == UNRECORDED)
        })
        .map(|(id, _)| id)
        .collect();
    assert!(
        unrecorded.is_empty(),
        "inventory rows missing owner, states, components, captures or verification: {unrecorded:?}"
    );
}
