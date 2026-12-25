use crate::{commands, management, palette, slash, ui, view};

use palette::{
    Answer, Context, Gate, Group, Interaction, Owner, PaletteState, Run, actions, child_index,
    highlight, interaction_actions, rank, sections,
};
use slash::{CatalogCommand, CatalogSkill, SuggestionKind, composer_suggestions, composer_trigger};
use ui::{Page, SessionRow};

#[test]
fn untrusted_transcript_actions_are_plain_text_and_unsupported_commands_are_refused() {
    let injected =
        "<a href=\"https://example.test\">open</a>\n/run arbitrary\n<script>execute()</script>";
    let message = ui::Message {
        id: "msg_fixture".into(),
        created: 1,
        streaming: false,
        author: "assistant".into(),
        text: String::new(),
        from_user: false,
        delivery: ui::DeliveryStatus::Sent,
        parts: vec![ui::MessagePart::Text(injected.into())],
        rating: None,
    };
    assert_eq!(view::transcript_body(&message, false), injected);
    assert_eq!(
        view::display(&ui::DisplayValue::Fields(
            [("action".into(), ui::DisplayValue::Text(injected.into()))]
                .into_iter()
                .collect()
        )),
        format!("action: {injected}")
    );
    let scope = commands::Scope::default();
    for name in ["run", "shell", "http", "navigate", "arbitrary"] {
        assert!(commands::run(name, "https://example.test", &scope).is_none());
    }
}

fn row(id: &str, title: &str) -> SessionRow {
    SessionRow {
        id: id.into(),
        title: title.into(),
        directory: Some(format!("/work/{id}")),
        parent_id: None,
        origin: None,
        activity: 1,
        archived: false,
        removed: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: false,
        waiting: false,
    }
}

fn context<'a>(rows: &'a [SessionRow], owner: Option<&'a Owner>) -> Context<'a> {
    Context {
        page: Page::Chat,
        selected_session: owner.and_then(|owner| owner.session_id.as_deref()),
        sessions: rows,
        owner,
        theme: "system",
        animations: true,
        switcher_open: false,
        chords: &|name| (name == "new").then(|| "⌘+N".into()),
    }
}

fn ids(list: &[palette::Action]) -> Vec<String> {
    list.iter().map(|action| action.id.clone()).collect()
}

fn session_owner(id: &str) -> Owner {
    Owner {
        session_id: Some(id.into()),
        can_send_to_parent: false,
        interactions: Vec::new(),
        gates: Vec::new(),
    }
}

#[test]
fn new_meeting_is_absent_from_command_palette_before_and_during_a_session() {
    let owner = session_owner("ses_engineering");
    for owner in [None, Some(&owner)] {
        let list = actions(&context(&[], owner));
        assert!(
            list.iter()
                .all(|item| item.label != "New Meeting" && item.id != "new-meeting"),
            "New Meeting must not appear in the command palette"
        );
    }
}

#[test]
fn without_an_owner_the_palette_hides_session_and_composer_commands() {
    let rows = [row("ses_a", "Alpha")];
    let list = actions(&context(&rows, None));
    let ids = ids(&list);
    assert_eq!(ids[0], "new-chat");
    assert_eq!(list[0].shortcut.as_deref(), Some("⌘+N"));
    assert_eq!(ids[1], "refresh");
    assert_eq!(
        &ids[2..8],
        [
            "go-projects",
            "go-sessions",
            "go-workspaces",
            "go-usage",
            "go-settings",
            "open-ses_a"
        ]
    );
    for hidden in [
        "command-new",
        "command-compact",
        "command-rename",
        "command-find",
        "command-auto",
        "command-approve-for-me",
        "command-models",
        "command-editor",
        "command-stash",
        "command-btw-send",
        "session-archive",
        "theme-system",
    ] {
        assert!(!ids.iter().any(|id| id == hidden), "{hidden}");
    }
    for shown in [
        "command-docs",
        "command-connect",
        "command-help",
        "command-settings",
        "theme-dark",
        "branch-diff",
        "toggle-animations",
        "toggle-switcher",
        "machine-backend",
        "check-for-updates",
    ] {
        assert!(ids.iter().any(|id| id == shown), "{shown}");
    }
    assert_eq!(ids.last().map(String::as_str), Some("check-for-updates"));
    let open = list
        .iter()
        .find(|action| action.id == "open-ses_a")
        .unwrap();
    assert_eq!(open.label, "Open Alpha");
    assert_eq!(open.detail.as_deref(), Some("ses_a"));
    assert_eq!(open.keywords, "ses_a Recent /work/ses_a");
    assert_eq!(open.run, Run::OpenSession("ses_a".into()));
    let help = list
        .iter()
        .find(|action| action.id == "command-help")
        .unwrap();
    assert_eq!(help.group, Group::System);
    assert_eq!(help.label, "Show commands and shortcuts");
    assert_eq!(help.detail.as_deref(), Some("/help"));
    assert_eq!(help.keywords, "help shortcuts keys keybinds");
    assert_eq!(
        help.run,
        Run::Command {
            name: "help",
            session: None
        }
    );
}

#[test]
fn a_session_owner_adds_session_commands_archive_actions_and_interactions() {
    let mut owner = session_owner("ses_a");
    owner.interactions = interaction_actions(Interaction::Stopped, true, false);
    let list = actions(&context(&[], Some(&owner)));
    let shown_ids = ids(&list);
    for shown in [
        "command-compact",
        "command-rename",
        "command-auto",
        "command-approve-for-me",
        "command-sandbox",
        "command-models",
        "command-stash",
        "session-archive",
        "session-unarchive",
        "session-delete",
        "interaction-chrome",
        "interaction-macos",
    ] {
        assert!(shown_ids.iter().any(|id| id == shown), "{shown}");
    }
    assert!(!shown_ids.iter().any(|id| id == "command-btw-send"));
    assert!(!shown_ids.iter().any(|id| id == "go-sessions"));
    let themes = list
        .iter()
        .find(|action| action.id == "command-themes")
        .unwrap();
    assert_eq!(
        themes.run,
        Run::Command {
            name: "theme",
            session: Some("ses_a".into())
        }
    );
    let groups: Vec<_> = [
        "models",
        "diff",
        "connect",
        "keep-awake",
        "auto",
        "compact",
        "docs",
    ]
    .iter()
    .map(|name| {
        list.iter()
            .find(|action| action.id == format!("command-{name}"))
            .unwrap()
            .group
    })
    .collect();
    assert_eq!(
        groups,
        [
            Group::Model,
            Group::WorkspaceGit,
            Group::ProvidersMcp,
            Group::Settings,
            Group::Autonomy,
            Group::Session,
            Group::System
        ]
    );
    let connect = list
        .iter()
        .find(|action| action.id == "command-connect")
        .unwrap();
    assert_eq!(connect.label, "Connect providers");
    let diff = list
        .iter()
        .find(|action| action.id == "command-diff")
        .unwrap();
    assert_eq!(diff.label, "Git working-tree diff");
    let archive = list
        .iter()
        .find(|action| action.id == "session-archive")
        .unwrap();
    assert_eq!(archive.label, "Archive Session");
    assert_eq!(
        archive.run,
        Run::SessionChange {
            kind: "archive",
            session: "ses_a".into()
        }
    );
    let btw = Owner {
        can_send_to_parent: true,
        ..session_owner("ses_b")
    };
    assert!(
        actions(&context(&[], Some(&btw)))
            .iter()
            .any(|action| action.id == "command-btw-send")
    );
    let new_chat = Owner {
        session_id: None,
        can_send_to_parent: false,
        interactions: Vec::new(),
        gates: Vec::new(),
    };
    let draft = ids(&actions(&context(&[], Some(&new_chat))));
    assert!(draft.iter().any(|id| id == "command-models"));
    assert!(!draft.iter().any(|id| id == "command-compact"));
    assert!(!draft.iter().any(|id| id == "session-archive"));
}

#[test]
fn interaction_actions_follow_the_interaction_state() {
    let ids = |list: Vec<palette::Action>| -> Vec<String> {
        list.into_iter().map(|action| action.id).collect()
    };
    assert_eq!(
        ids(interaction_actions(Interaction::Error, true, false)),
        ["interaction-refresh"]
    );
    assert_eq!(
        ids(interaction_actions(Interaction::Unavailable, true, false)),
        ["interaction-chrome", "interaction-macos"]
    );
    assert!(interaction_actions(Interaction::Unavailable, false, false).is_empty());
    assert!(interaction_actions(Interaction::Stopped, true, true).is_empty());
    assert!(interaction_actions(Interaction::Active, true, false).is_empty());
    let chrome = interaction_actions(Interaction::Stopped, true, false);
    assert_eq!(chrome[0].label, "Request Chrome control");
    assert_eq!(chrome[1].label, "Request macOS control");
    assert_eq!(chrome[0].group, Group::Session);
}

#[test]
fn palette_interaction_actions_dispatch_for_the_current_session() {
    let scope = commands::Scope::default();
    for run in [
        Run::RefreshInteraction,
        Run::RequestChrome,
        Run::RequestMacos,
    ] {
        assert!(palette::effect(&run, &scope).is_none());
    }
    let session = row("ses_a", "Example");
    let scope = commands::Scope {
        revision: Some(7),
        session: Some(&session),
    };
    for run in [
        Run::RefreshInteraction,
        Run::RequestChrome,
        Run::RequestMacos,
    ] {
        assert!(
            palette::effect(&run, &scope).is_some(),
            "{run:?} does not dispatch"
        );
    }
}

#[test]
fn customize_rows_reflect_the_current_window_state() {
    let mut window = context(&[], None);
    window.theme = "dark";
    window.animations = false;
    window.switcher_open = true;
    let list = actions(&window);
    let find = |id: &str| list.iter().find(|action| action.id == id).unwrap();
    assert!(!list.iter().any(|action| action.id == "theme-dark"));
    assert_eq!(find("theme-system").label, "Theme: System");
    assert_eq!(find("theme-onedark-pro").label, "Theme: One Dark Pro");
    assert_eq!(find("toggle-animations").label, "Animations: Turn on");
    assert_eq!(
        find("toggle-switcher").detail.as_deref(),
        Some("Close the switcher")
    );
    assert_eq!(find("toggle-companion").label, "Toggle Session companion");
    assert_eq!(find("companion-window").label, "Open companion window");
    assert_eq!(
        palette::effect(&find("companion-window").run, &commands::Scope::default()),
        Some(palette::Effect::CompanionWindow)
    );
    window.page = Page::Settings;
    assert!(
        !actions(&window)
            .iter()
            .any(|action| action.id == "go-settings")
    );
}

#[test]
fn search_ranks_prefix_then_word_then_substring_then_keywords() {
    let list = actions(&context(&[row("ses_a", "Alpha")], None));
    let usage = list.iter().find(|action| action.id == "go-usage").unwrap();
    assert_eq!(rank(usage, ""), Some(0));
    assert_eq!(rank(usage, "go"), Some(0));
    assert_eq!(rank(usage, "usage"), Some(1));
    assert_eq!(rank(usage, "sag"), Some(2));
    assert_eq!(rank(usage, "quotas"), Some(3));
    assert_eq!(rank(usage, "zzz"), None);
    let grouped = sections(&list, "");
    let labels: Vec<_> = grouped.iter().map(|(group, _)| group.label()).collect();
    assert_eq!(
        labels,
        [
            "View",
            "Session",
            "Model",
            "Usage",
            "Workspace & Git",
            "Providers & MCP",
            "Navigation",
            "Customize",
            "Settings",
            "System"
        ]
    );
    let found = sections(&list, "  THEME: ONE ");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0.label(), "Results");
    assert_eq!(
        found[0]
            .1
            .iter()
            .map(|action| action.id.as_str())
            .collect::<Vec<_>>(),
        [
            "theme-onedark-light",
            "theme-onedark-dark",
            "theme-onedark-pro"
        ]
    );
    let ranked = sections(&list, "alpha");
    assert_eq!(ranked[0].1[0].id, "open-ses_a");
    assert!(sections(&list, "no such command").is_empty());
}

#[test]
fn keyboard_navigation_wraps_and_one_activation_runs_once() {
    let owner = session_owner("ses_a");
    let list = actions(&context(&[], Some(&owner)));
    let flat: Vec<_> = sections(&list, "")
        .into_iter()
        .flat_map(|(_, items)| items)
        .collect();
    let mut state = PaletteState::default();
    assert!(state.choose(&flat, Some("ses_a")).is_none());
    state.open();
    assert!(state.is_open());
    state.key("ArrowUp", flat.len());
    assert_eq!(state.active, flat.len() - 1);
    state.key("ArrowDown", flat.len());
    assert_eq!(state.active, 0);
    state.key("End", flat.len());
    assert_eq!(state.active, flat.len() - 1);
    state.key("Home", flat.len());
    state.key("ArrowDown", flat.len());
    assert_eq!(state.active, 1);
    state.set_query("comp".into());
    assert_eq!(state.active, 0);
    state.set_query(String::new());
    let first = flat[0].run.clone();
    assert_eq!(state.choose(&flat, Some("ses_a")), Some(first));
    assert!(!state.is_open());
    assert_eq!(state.choose(&flat, Some("ses_a")), None);
    state.open();
    assert_eq!(state.query, "");
    state.key("Escape", flat.len());
    assert!(!state.is_open());
}

#[test]
fn pointer_selection_requires_a_visible_current_action_and_settles_only_once() {
    let owner = session_owner("ses_a");
    let list = actions(&context(&[], Some(&owner)));
    let selected = Run::Command {
        name: "compact",
        session: Some("ses_a".into()),
    };
    let mut state = PaletteState::default();
    state.open();
    state.set_query("no such command".into());
    assert_eq!(state.click(&list, &selected, Some("ses_a")), None);
    state.set_query("compact".into());
    assert_eq!(state.click(&list, &selected, Some("ses_b")), None);
    assert!(state.is_open());
    assert_eq!(
        state.click(&list, &selected, Some("ses_a")),
        Some(selected.clone())
    );
    assert_eq!(state.click(&list, &selected, Some("ses_a")), None);
}

#[test]
fn a_stale_session_action_is_refused_after_the_owner_changes() {
    let owner = session_owner("ses_a");
    let list = actions(&context(&[], Some(&owner)));
    let compact: Vec<_> = list
        .iter()
        .filter(|action| action.id == "command-compact" || action.id == "session-delete")
        .collect();
    let mut state = PaletteState::default();
    state.open();
    assert_eq!(state.choose(&compact, Some("ses_b")), None);
    assert!(state.is_open());
    assert_eq!(state.choose(&compact, None), None);
    assert_eq!(
        state.choose(&compact, Some("ses_a")),
        Some(Run::Command {
            name: "compact",
            session: Some("ses_a".into())
        })
    );
    let global: Vec<_> = list
        .iter()
        .filter(|action| action.id == "refresh")
        .collect();
    state.open();
    assert_eq!(state.choose(&global, Some("ses_b")), Some(Run::Refresh));
}

#[test]
fn composer_suggestions_merge_commands_and_skills_without_duplicates() {
    let backend = [
        CatalogCommand {
            name: "review".into(),
            description: Some("Review changes".into()),
        },
        CatalogCommand {
            name: "compact".into(),
            description: Some("Backend compact".into()),
        },
    ];
    let skills = [
        CatalogSkill {
            slash: false,
            id: "garm".into(),
            name: "Garm".into(),
            description: Some("Guard".into()),
        },
        CatalogSkill {
            slash: false,
            id: "lint".into(),
            name: "lint".into(),
            description: Some("Lint the code".into()),
        },
    ];
    let trigger = composer_trigger("/comp", 5).unwrap();
    let found = composer_suggestions(&trigger, &backend, &skills);
    assert_eq!(
        found
            .iter()
            .map(|item| (item.kind, item.label.as_str(), item.insert.as_str()))
            .collect::<Vec<_>>(),
        [
            (SuggestionKind::Local, "/compact", "/compact "),
            (SuggestionKind::Local, "/summarize", "/summarize "),
            (SuggestionKind::Local, "/companion", "/companion "),
            (SuggestionKind::Local, "/keep-awake", "/keep-awake "),
        ]
    );
    let review = composer_suggestions(&composer_trigger("/rev", 4).unwrap(), &backend, &skills);
    assert_eq!(
        review
            .iter()
            .map(|item| (item.kind, item.label.as_str()))
            .collect::<Vec<_>>(),
        [
            (SuggestionKind::Local, "/btw-send"),
            (SuggestionKind::Local, "/previous-child"),
            (SuggestionKind::Local, "/previous-view"),
            (SuggestionKind::Backend, "/review"),
        ]
    );
    assert_eq!(review[3].description.as_deref(), Some("Review changes"));
    let every = composer_suggestions(&composer_trigger("/", 1).unwrap(), &backend, &skills);
    assert_eq!(every.len(), 12);
    assert_eq!(every[0].label, "/new");
    assert_eq!(every[1].label, "/clear");
    let summary = composer_suggestions(&composer_trigger("/summ", 5).unwrap(), &backend, &skills);
    assert_eq!(summary[0].label, "/summarize");
    let by_description =
        composer_suggestions(&composer_trigger("/guard", 6).unwrap(), &backend, &skills);
    assert!(by_description.is_empty());
    let skill = composer_suggestions(&composer_trigger("$gar", 4).unwrap(), &backend, &skills);
    assert_eq!(skill.len(), 1);
    assert_eq!(skill[0].kind, SuggestionKind::Skill);
    assert_eq!(skill[0].label, "$Garm");
    assert_eq!(skill[0].insert, "$Garm ");
    let lint = composer_suggestions(&composer_trigger("$code", 5).unwrap(), &backend, &skills);
    assert_eq!(lint[0].label, "$lint");
}

#[test]
fn native_effects_cover_navigation_find_models_rail_and_quit() {
    use palette::{Effect, SessionTool, native_actions, shortcut_effect};
    use ui::Intent;
    let idle = [row("ses_a", "Alpha")];
    let mut rows = idle.clone();
    rows[0].running = true;
    let owner = session_owner("ses_a");
    let idle_scope = commands::Scope {
        revision: Some(4),
        session: Some(&idle[0]),
    };
    let idle_actions = native_actions(actions(&context(&idle, Some(&owner))), &idle_scope);
    assert!(idle_actions.iter().all(|action| !matches!(
        action.id.as_str(),
        "session-interrupt" | "command-background"
    )));
    let scope = commands::Scope {
        revision: Some(4),
        session: Some(&rows[0]),
    };
    let list = native_actions(actions(&context(&rows, Some(&owner))), &scope);
    let ids: Vec<_> = list.iter().map(|action| action.id.as_str()).collect();
    for id in [
        "new-chat",
        "refresh",
        "go-projects",
        "open-ses_a",
        "theme-dark",
        "command-exit",
        "command-models",
        "command-archive",
        "command-background",
        "command-defer",
        "session-interrupt",
        "command-parent",
        "command-next-child",
        "command-previous-child",
        "command-sidebar",
        "command-compact",
        "command-fork",
        "command-find",
        "command-terminals",
        "command-session-actions",
        "command-processes",
        "command-plugins",
        "command-connect",
        "command-mcp",
        "command-remote",
        "command-browser",
        "command-stash",
        "command-themes",
        "command-share",
        "command-toggle-thinking",
        "session-delete",
        "toggle-animations",
        "toggle-switcher",
        "command-companion",
        "toggle-companion",
        "machine-backend",
        "check-for-updates",
    ] {
        assert!(ids.contains(&id), "{id}");
    }
    for id in ["command-help", "branch-diff"] {
        assert!(!ids.contains(&id), "{id}");
    }
    let effect = |id: &str| {
        let action = list.iter().find(|action| action.id == id).unwrap();
        palette::effect(&action.run, &scope)
    };
    assert_eq!(
        effect("check-for-updates"),
        Some(Effect::Intent(Box::new(Intent::CheckForUpdates)))
    );
    assert_eq!(
        effect("command-connect"),
        Some(Effect::Panel(management::Tab::Providers))
    );
    assert_eq!(
        effect("command-mcp"),
        Some(Effect::Panel(management::Tab::Mcp))
    );
    assert_eq!(
        effect("new-chat"),
        Some(Effect::Intent(Box::new(Intent::NewChat)))
    );
    assert_eq!(
        effect("open-ses_a"),
        Some(Effect::Intent(Box::new(Intent::SelectSession {
            revision: 4,
            session_id: "ses_a".into()
        })))
    );
    assert_eq!(effect("theme-dark"), Some(Effect::Theme("dark")));
    assert_eq!(effect("command-exit"), Some(Effect::ConfirmQuit));
    assert_eq!(effect("command-models"), Some(Effect::Models));
    assert_eq!(effect("command-sidebar"), Some(Effect::ToggleSwitcher));
    assert_eq!(
        effect("command-compact"),
        Some(Effect::ManageSession(ui::SessionManage::Compact))
    );
    assert_eq!(
        effect("command-fork"),
        Some(Effect::ManageSession(ui::SessionManage::Fork))
    );
    assert_eq!(effect("command-find"), Some(Effect::Find(String::new())));
    assert_eq!(effect("command-themes"), Some(Effect::Appearance));
    assert_eq!(effect("command-stash"), Some(Effect::Stash));
    assert_eq!(
        effect("command-plugins"),
        Some(Effect::Panel(management::Tab::Plugins))
    );
    assert_eq!(
        effect("command-terminals"),
        Some(Effect::SessionTool(SessionTool::Terminals))
    );
    assert_eq!(
        effect("command-parent"),
        Some(Effect::Note("This Session has no parent.".into()))
    );
    assert_eq!(
        effect("command-background"),
        Some(Effect::ManageSession(ui::SessionManage::Background))
    );
    assert_eq!(
        effect("session-interrupt"),
        Some(Effect::Intent(Box::new(Intent::Stop {
            revision: 4,
            session_id: "ses_a".into(),
        })))
    );
    assert_eq!(
        effect("command-defer"),
        Some(Effect::ManageSession(ui::SessionManage::Defer))
    );
    assert_eq!(
        effect("command-approve-for-me"),
        Some(Effect::ManageSession(ui::SessionManage::SetApproval(
            ui::Autonomy::ApproveForMe
        )))
    );
    assert_eq!(
        effect("command-always-ask"),
        Some(Effect::ManageSession(ui::SessionManage::SetApproval(
            ui::Autonomy::Manual
        )))
    );
    assert_eq!(
        effect("command-auto"),
        Some(Effect::ManageSession(ui::SessionManage::SetApproval(
            ui::Autonomy::Auto
        )))
    );
    assert!(palette::steer_draft(&idle_scope).is_none());
    let steer = palette::steer_draft(&scope).unwrap();
    assert_eq!(
        palette::effect(&steer.run, &scope),
        Some(Effect::SteerDraft)
    );
    assert_eq!(
        palette::effect(
            &steer.run,
            &commands::Scope {
                revision: Some(5),
                ..scope
            }
        ),
        None
    );
    let different = row("ses_elsewhere", "Different Session");
    let changed_owner = commands::Scope {
        revision: Some(4),
        session: Some(&different),
    };
    for id in [
        "session-interrupt",
        "command-background",
        "command-defer",
        "command-approve-for-me",
    ] {
        let action = list.iter().find(|action| action.id == id).unwrap();
        assert_eq!(palette::effect(&action.run, &changed_owner), None);
    }
    assert_eq!(effect("toggle-animations"), Some(Effect::ToggleAnimations));
    for (id, change) in [
        ("command-archive", ui::SessionManage::Archive),
        ("session-archive", ui::SessionManage::Archive),
        ("command-unarchive", ui::SessionManage::Unarchive),
        ("session-unarchive", ui::SessionManage::Unarchive),
        ("command-delete", ui::SessionManage::Delete),
        ("session-delete", ui::SessionManage::Delete),
    ] {
        assert_eq!(
            effect(id),
            Some(Effect::ManageSession(change.clone())),
            "{id}"
        );
        assert_eq!(
            shortcut_effect(change.name(), &scope),
            Some(Effect::ManageSession(change))
        );
    }
    assert_eq!(
        effect("machine-backend"),
        Some(Effect::Intent(Box::new(Intent::Show(Page::Settings))))
    );
    let offline = commands::Scope::default();
    assert_eq!(
        palette::effect(&Run::OpenSession("ses_a".into()), &offline),
        None
    );
    assert_eq!(shortcut_effect("palette", &offline), Some(Effect::Palette));
    assert_eq!(
        shortcut_effect("new", &offline),
        Some(Effect::Intent(Box::new(Intent::NewChat)))
    );
    assert_eq!(
        shortcut_effect("settings", &offline),
        Some(Effect::Intent(Box::new(Intent::Show(Page::Settings))))
    );
    assert_eq!(
        shortcut_effect("find", &offline),
        Some(Effect::Note("Open a Session to use this command.".into()))
    );
    assert_eq!(
        shortcut_effect("find", &scope),
        Some(Effect::Find(String::new()))
    );
    assert_eq!(
        shortcut_effect("sidebar", &offline),
        Some(Effect::ToggleSwitcher)
    );
    assert_eq!(
        shortcut_effect("companion", &offline),
        Some(Effect::ToggleCompanion)
    );
    assert_eq!(
        shortcut_effect("next-child", &scope),
        Some(Effect::Intent(Box::new(Intent::OpenSibling {
            revision: 4,
            session_id: "ses_a".into(),
            parent_id: None,
            forward: true
        })))
    );
    assert_eq!(shortcut_effect("variants", &scope), Some(Effect::Models));
    assert_eq!(shortcut_effect("help", &scope), None);
}

#[test]
fn native_goal_routes_objectives_and_exposes_inspection_only_for_the_selected_session() {
    let mut state = ui::State {
        page: Page::Chat,
        ..Default::default()
    };
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 4,
        version: "synthetic".into(),
        pid: 1,
    };
    let owner = session_owner("ses_a");
    state.chat.selected_session = owner.session_id.clone();
    for running in [true, false] {
        let mut session = row("ses_a", "Alpha");
        session.running = running;
        state.chat.session = Some(session.clone());
        let scope = commands::Scope::of(&state);
        let effect = commands::composer("/goal complete all assigned tasks", false, &state)
            .expect("local Goal command, never chat");
        assert!(!matches!(effect, palette::Effect::Note(_)), "{effect:?}");
        assert!(!effect.clears_composer());
        let list = palette::native_actions(actions(&context(&[session], Some(&owner))), &scope);
        let goal = list.iter().find(|a| a.id == "command-goal").unwrap();
        assert_eq!(goal.group, Group::Autonomy);
        let inspect = palette::effect(&goal.run, &scope).unwrap();
        assert_eq!(Some(inspect), commands::composer("/GOAL", false, &state));
        assert!(palette::effect(&goal.run, &commands::Scope::default()).is_none());
    }
}

#[test]
fn native_goal_never_submits_a_compact_paste_as_a_prompt() {
    let mut state = ui::State {
        page: Page::Chat,
        ..Default::default()
    };
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 4,
        version: "fixture".into(),
        pid: 1,
    };
    state.chat.selected_session = Some("ses_a".into());
    state.chat.session = Some(row("ses_a", "Alpha"));
    let objective = format!("Finish the review\n\n{}", "確認 🧪".repeat(500));
    for prefix in ["", "/goal "] {
        let mut draft = view::DraftEditor::default();
        draft.edit(prefix.into());
        let paste = if prefix.is_empty() {
            format!("/GOAL\n{objective}")
        } else {
            objective.clone()
        };
        draft.paste_text(&paste, prefix.len(), 0, true).unwrap();
        let before = draft.text().to_owned();
        assert_eq!(draft.goal().as_ref(), Some(&objective));
        assert!(
            draft
                .send(&state, None, || panic!("Goal entered prompt admission"))
                .is_none()
        );
        assert_eq!(draft.text(), before);
        assert_eq!(draft.pastes()[0].text, paste);
    }
}

#[test]
fn native_goal_only_clears_the_matching_unchanged_text_draft() {
    let mut state = ui::State::default();
    state.chat.selected_session = Some("ses_a".into());
    let mut draft = view::DraftEditor::default();
    for (accepted, clear) in [("Other", false), ("Check inputs", true)] {
        draft.edit("/goal Check inputs".into());
        draft.await_command(&state);
        state.session_action.started += 1;
        draft.sync(&state);
        assert_eq!(draft.goal().as_deref(), Some("Check inputs"));
        state.session_action.completed = state.session_action.started;
        state.session_action.accepted_goal = Some(("ses_a".into(), accepted.into()));
        draft.sync(&state);
        assert_eq!(draft.text().is_empty(), clear);
    }
    draft.edit("/goal Check inputs".into());
    draft.await_command(&state);
    draft.edit("Changed while waiting".into());
    state.session_action.completed += 1;
    draft.sync(&state);
    assert_eq!(draft.text(), "Changed while waiting");
    draft.edit("/goal Check inputs".into());
    draft
        .paste_image(std::sync::Arc::from(b"\x89PNG\r\n\x1a\n".as_slice()), 6, 0)
        .unwrap();
    assert!(draft.image_prompt_error().is_some());
    assert!(
        draft
            .send(&state, None, || panic!("attachment escaped"))
            .is_none()
    );
    assert_eq!(draft.images().len(), 1);
}

#[test]
fn native_goal_rechecks_selected_session_busy_state_and_baseline_before_replacement() {
    use crate::companion::{
        Context as PolicyContext, Owner, SessionPolicy, Snapshot, policy_intent,
    };
    let mut state = ui::State {
        page: Page::Chat,
        ..Default::default()
    };
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 4,
        version: "fixture".into(),
        pid: 1,
    };
    state.chat.selected_session = Some("ses_a".into());
    state.chat.session = Some(row("ses_a", "Alpha"));
    let owner = Owner::current(&state).unwrap();
    let mut panel = Snapshot::new(owner.clone());
    let policy = SessionPolicy::reported(&serde_json::json!({
        "revision":9,"goal":{"text":"Initial","status":"active"},
        "goalRequest":{"text":"Update","status":"generating","generation":2},
        "effective":{"permissions":"manual","guardrails":"auto","answers":"manual","deferred":false}
    }))
    .unwrap();
    let change = |text: &str, revision| ui::SessionManage::SetGoal {
        text: text.into(),
        previous: policy.goal.clone(),
        policy_revision: Some(revision),
    };
    panel.context = ui::Read::Ready(PolicyContext {
        completes_goal: true,
        policy: Ok(policy.clone()),
        defaults: Err(String::new()),
        guardrails: Err(String::new()),
        tasks: Ok(vec![]),
        compactions: Ok(Default::default()),
    });
    state.companion = Some(panel);
    for duplicate in ["Initial", "Update"] {
        assert!(policy_intent(&state, &owner, change(duplicate, 9)).is_none());
    }
    assert!(policy_intent(&state, &owner, change("Next", 8)).is_none());
    assert!(matches!(
        policy_intent(&state, &owner, change("Next", 9)),
        Some(ui::Intent::ManageSession { revision: 4, .. })
    ));
    state.session_action.busy = true;
    assert!(policy_intent(&state, &owner, change("Next", 9)).is_none());
    state.session_action.busy = false;
    state.chat.selected_session = Some("ses_b".into());
    assert!(policy_intent(&state, &owner, change("Next", 9)).is_none());
    assert_eq!(
        commands::composer("/goal Next", false, &state),
        Some(palette::Effect::Note(ui::NEEDS_SESSION.into()))
    );
}

#[test]
fn palette_offers_commands_that_require_typed_arguments() {
    let rows = [row("ses_a", "Alpha")];
    let owner = session_owner("ses_a");
    let scope = commands::Scope {
        revision: Some(4),
        session: Some(&rows[0]),
    };
    let list = palette::native_actions(actions(&context(&rows, Some(&owner))), &scope);
    for id in ["command-rename", "command-cd", "command-daybreak"] {
        let action = list.iter().find(|action| action.id == id).unwrap();
        let expected = id.strip_prefix("command-").unwrap();
        assert_eq!(
            palette::effect(&action.run, &scope),
            Some(palette::Effect::ComposeCommand(expected))
        );
    }
}

#[test]
fn palette_routes_session_tools_and_only_offers_parent_messaging_in_a_side_chat() {
    use palette::{Effect, SessionTool::*};

    let rows = [row("ses_a", "Alpha")];
    let mut owner = session_owner("ses_a");
    let scope = commands::Scope {
        revision: Some(4),
        session: Some(&rows[0]),
    };
    let list = palette::native_actions(actions(&context(&rows, Some(&owner))), &scope);
    assert!(!list.iter().any(|action| action.id == "command-btw-send"));
    owner.can_send_to_parent = true;
    let list = palette::native_actions(actions(&context(&rows, Some(&owner))), &scope);
    for (name, tool) in [
        ("btw", SideChat(String::new())),
        ("btw-send", MessageParent(String::new())),
        ("editor", EditDraft),
        ("prompt", Generation(String::new())),
        ("suggest", Prediction(String::new())),
        ("session-actions", Assist),
        ("terminals", Terminals),
        ("undo", Undo),
    ] {
        let action = list
            .iter()
            .find(|action| action.id == format!("command-{name}"))
            .unwrap_or_else(|| panic!("missing {name}"));
        assert_eq!(
            palette::effect(&action.run, &scope),
            Some(Effect::SessionTool(tool))
        );
    }
}

fn bound_chords(name: &str) -> Option<String> {
    let chords = crate::keyboard::bindings(&Default::default())
        .iter()
        .filter(|entry| entry.action == name)
        .map(|entry| crate::keyboard::shortcut_label(&entry.binding, true))
        .collect::<Vec<_>>()
        .join(", ");
    (!chords.is_empty()).then_some(chords)
}

fn gate(id: &str, answers: &[Answer]) -> Gate {
    Gate {
        key: view::RequestKey {
            revision: 3,
            owner_session_id: "ses_child".into(),
            id: id.into(),
        },
        kind: "Permission",
        title: "Run bun run build".into(),
        answers: answers.to_vec(),
    }
}

#[test]
fn view_commands_form_their_own_section_with_the_bound_shortcuts() {
    let owner = session_owner("ses_a");
    let list = actions(&Context {
        chords: &bound_chords,
        ..context(&[], Some(&owner))
    });
    let shown: Vec<_> = [
        "canvas",
        "focus-sheet",
        "timeline",
        "previous-view",
        "next-view",
    ]
    .iter()
    .map(|name| {
        let action = list
            .iter()
            .find(|action| action.id == format!("command-{name}"))
            .unwrap();
        (action.group, action.shortcut.clone().unwrap())
    })
    .collect();
    assert_eq!(
        shown,
        [
            (Group::View, "⌘+1".to_owned()),
            (Group::View, "⌘+2".to_owned()),
            (Group::View, "⌘+3".to_owned()),
            (Group::View, "⌘+[".to_owned()),
            (Group::View, "⌘+]".to_owned()),
        ]
    );
    let grouped = sections(&list, "");
    let labels: Vec<_> = grouped.iter().map(|(group, _)| group.label()).collect();
    assert_eq!(
        labels,
        [
            "View",
            "Session",
            "Model",
            "Autonomy",
            "Usage",
            "Workspace & Git",
            "Providers & MCP",
            "Navigation",
            "Customize",
            "Settings",
            "System"
        ]
    );
    let autonomy: Vec<_> = grouped
        .iter()
        .find(|(group, _)| *group == Group::Autonomy)
        .unwrap()
        .1
        .iter()
        .map(|action| action.id.as_str())
        .collect();
    for id in [
        "command-always-ask",
        "command-approve-for-me",
        "command-auto",
        "command-sandbox",
        "command-defer",
    ] {
        assert!(autonomy.contains(&id), "{id}");
    }
    let usage: Vec<_> = grouped
        .iter()
        .find(|(group, _)| *group == Group::Usage)
        .unwrap()
        .1
        .iter()
        .map(|action| action.id.as_str())
        .collect();
    assert_eq!(usage, ["go-usage", "command-usage"]);
}

#[test]
fn gate_rows_exist_only_while_a_gate_is_pending_and_carry_the_decision_keys() {
    let calm = session_owner("ses_a");
    assert!(
        !actions(&context(&[], Some(&calm)))
            .iter()
            .any(|action| action.group == Group::Gate)
    );
    assert!(
        sections(&actions(&context(&[], Some(&calm))), "")
            .iter()
            .all(|(group, _)| *group != Group::Gate)
    );

    let mut pending = session_owner("ses_a");
    pending.gates = vec![gate("req_bundle", &Answer::ALL)];
    let list = actions(&context(&[], Some(&pending)));
    let rows: Vec<_> = list
        .iter()
        .filter(|action| action.group == Group::Gate)
        .collect();
    assert_eq!(
        rows.iter()
            .map(|action| (
                action.label.as_str(),
                action.shortcut.as_deref().unwrap(),
                action.detail.as_deref().unwrap()
            ))
            .collect::<Vec<_>>(),
        [
            ("Deny", "n", "Permission · Run bun run build"),
            ("Allow once", "y", "Permission · Run bun run build"),
            (
                "Allow for this Session",
                "a",
                "Permission · Run bun run build"
            ),
        ]
    );
    assert_eq!(sections(&list, "")[0].0, Group::Gate);
    assert_eq!(
        rows[1].run,
        Run::Gate {
            key: pending.gates[0].key.clone(),
            answer: Answer::Once
        }
    );

    pending.gates = vec![gate("req_bundle", &[Answer::Deny, Answer::Once])];
    let limited = actions(&context(&[], Some(&pending)));
    assert_eq!(
        limited
            .iter()
            .filter(|action| action.group == Group::Gate)
            .count(),
        2
    );
    let found = sections(&limited, "allow once");
    assert_eq!(found[0].1[0].id, "gate-req_bundle-y");
}

#[test]
fn a_gate_run_resolves_only_against_the_revision_that_raised_it() {
    let run = Run::Gate {
        key: gate("req_bundle", &Answer::ALL).key,
        answer: Answer::Deny,
    };
    let scope = |revision| commands::Scope {
        revision,
        session: None,
    };
    assert_eq!(
        palette::effect(&run, &scope(Some(3))),
        Some(palette::Effect::Gate {
            key: gate("req_bundle", &Answer::ALL).key,
            answer: Answer::Deny
        })
    );
    assert_eq!(palette::effect(&run, &scope(Some(4))), None);
    assert!(
        !palette::Effect::Gate {
            key: gate("req_bundle", &Answer::ALL).key,
            answer: Answer::Deny
        }
        .clears_composer()
    );
}

#[test]
fn matched_letters_are_marked_term_by_term_and_scrolling_counts_the_headings() {
    assert_eq!(
        highlight("Show the Canvas view", "can"),
        [
            ("Show the ".to_owned(), false),
            ("Can".to_owned(), true),
            ("vas view".to_owned(), false)
        ]
    );
    assert_eq!(
        highlight("Next view", "nv"),
        [
            ("N".to_owned(), true),
            ("ext ".to_owned(), false),
            ("v".to_owned(), true),
            ("iew".to_owned(), false)
        ]
    );
    assert_eq!(
        highlight("Archive Session", ""),
        [("Archive Session".to_owned(), false)]
    );
    let owner = session_owner("ses_a");
    let list = actions(&context(&[], Some(&owner)));
    let grouped = sections(&list, "");
    let first_of_second = grouped[0].1.len();
    assert_eq!(child_index(&grouped, 0), 1);
    assert_eq!(child_index(&grouped, first_of_second - 1), first_of_second);
    assert_eq!(child_index(&grouped, first_of_second), first_of_second + 2);
}

#[test]
fn the_palette_keeps_mention_after_it_left_the_plus_menu() {
    let list = actions(&context(&[], None));
    let mention = list
        .iter()
        .find(|action| action.id == "composer-mention")
        .unwrap();
    assert_eq!(mention.label, "Mention a file or agent");
    assert_eq!(mention.run, Run::Mention);
}
