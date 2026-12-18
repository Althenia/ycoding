#[path = "../src/slash.rs"]
mod slash;

use serde_json::json;
use slash::{
    BUILT_IN_SLASH_COMMANDS, CatalogRead, Completion, ComposerCatalog, DesktopSlash, Keyed,
    SlashAction, Trigger, TriggerKind, byte_offset, completion_status, composer_slash,
    composer_suggestions, composer_trigger, desktop_slash_command, insert_completion,
    project_catalog, slash_action, utf16_offset,
};

fn built_in(name: &'static str) -> Option<DesktopSlash> {
    Some(DesktopSlash::BuiltIn {
        name,
        argument: None,
    })
}
fn with_argument(name: &'static str, argument: &str) -> Option<DesktopSlash> {
    Some(DesktopSlash::BuiltIn {
        name,
        argument: Some(argument.into()),
    })
}
fn local(name: &str, args: &str) -> SlashAction {
    SlashAction::Local {
        name: name.into(),
        args: args.into(),
    }
}
fn backend(name: &str, args: &str) -> SlashAction {
    SlashAction::Backend {
        name: name.into(),
        args: args.into(),
    }
}
fn trigger(kind: TriggerKind, start: usize, query: &str) -> Option<Trigger> {
    Some(Trigger {
        kind,
        start,
        query: query.into(),
    })
}
const NONE: [&str; 0] = [];

#[test]
fn the_catalog_lists_the_sixty_four_reference_commands_in_order() {
    let names: Vec<_> = BUILT_IN_SLASH_COMMANDS.iter().map(|c| c.name).collect();
    assert_eq!(
        names,
        [
            "new",
            "docs",
            "exit",
            "editor",
            "btw",
            "btw-send",
            "suggest",
            "prompt",
            "cd",
            "defer",
            "compact",
            "connect",
            "mcp",
            "status",
            "restart",
            "debug",
            "models",
            "variants",
            "agents",
            "skills",
            "themes",
            "always-ask",
            "approve-for-me",
            "auto",
            "sandbox",
            "goal",
            "daybreak",
            "rename",
            "fork",
            "archive",
            "unarchive",
            "delete",
            "share",
            "unshare",
            "parent",
            "next-child",
            "previous-child",
            "sidebar",
            "companion",
            "live-control",
            "move",
            "undo",
            "redo",
            "diff",
            "terminals",
            "session-actions",
            "processes",
            "background",
            "browser",
            "plugins",
            "pair",
            "remote",
            "dots",
            "keep-awake",
            "stash",
            "canvas",
            "focus-sheet",
            "timeline",
            "previous-view",
            "next-view",
            "find",
            "copy",
            "export",
            "help",
            "workspaces",
            "projects",
            "sessions",
            "usage",
            "settings",
            "toggle-thinking",
        ]
    );
    let mut every: Vec<_> = BUILT_IN_SLASH_COMMANDS
        .iter()
        .flat_map(|c| std::iter::once(c.name).chain(c.aliases.iter().copied()))
        .collect();
    let total = every.len();
    every.sort_unstable();
    every.dedup();
    assert_eq!(every.len(), total);
    for command in BUILT_IN_SLASH_COMMANDS {
        assert!(!command.description.is_empty());
        for name in std::iter::once(command.name).chain(command.aliases.iter().copied()) {
            let parsed = desktop_slash_command(&format!("/{name}"), &NONE);
            let Some(DesktopSlash::BuiltIn { name: kind, .. }) = parsed else {
                panic!("/{name} did not parse")
            };
            assert_eq!(kind, command.name);
        }
    }
}

#[test]
fn every_built_in_command_and_alias_parses_case_insensitively() {
    let simple = [
        ("/new", "new"),
        ("/clear", "new"),
        ("/compact", "compact"),
        ("/summarize", "compact"),
        ("/mcps", "mcp"),
        ("/mo", "models"),
        ("/variant", "variants"),
        ("/agent", "agents"),
        ("/skill", "skills"),
        ("/theme", "themes"),
        ("/terminal", "terminals"),
        ("/chrome", "browser"),
        ("/shortcuts", "help"),
        ("/keys", "help"),
        ("/keybinds", "help"),
        ("/project-settings", "projects"),
        ("/resume", "sessions"),
        ("/continue", "sessions"),
        ("/thinking", "toggle-thinking"),
        ("/quit", "exit"),
        ("/q", "exit"),
    ];
    for (input, kind) in simple {
        assert_eq!(desktop_slash_command(input, &NONE), built_in(kind));
        assert_eq!(
            desktop_slash_command(&input.to_uppercase(), &NONE),
            built_in(kind)
        );
    }
    assert_eq!(
        desktop_slash_command("/models gpt", &NONE),
        built_in("models")
    );
}

#[test]
fn argument_commands_keep_their_trimmed_argument() {
    assert_eq!(
        desktop_slash_command("/goal finish tests", &NONE),
        with_argument("goal", "finish tests")
    );
    assert_eq!(desktop_slash_command("/goal", &NONE), built_in("goal"));
    assert_eq!(desktop_slash_command("/GOAL   ", &NONE), built_in("goal"));
    assert_eq!(
        desktop_slash_command("/daybreak at 9\nthen ship", &NONE),
        with_argument("daybreak", "at 9\nthen ship")
    );
    assert_eq!(
        desktop_slash_command("/rename  New title  ", &NONE),
        with_argument("rename", "New title")
    );
    assert_eq!(desktop_slash_command("/rename", &NONE), built_in("rename"));
    assert_eq!(
        desktop_slash_command("/find needle in haystack", &NONE),
        with_argument("find", "needle in haystack")
    );
}

#[test]
fn unknown_names_fall_back_to_backend_commands_or_a_plain_prompt() {
    let review = ["review"];
    assert_eq!(
        desktop_slash_command("/review src/app.ts", &review),
        Some(DesktopSlash::Backend {
            command: "review".into(),
            arguments: "src/app.ts".into()
        })
    );
    assert_eq!(
        desktop_slash_command("/Review x", &["Review"]),
        Some(DesktopSlash::Backend {
            command: "Review".into(),
            arguments: "x".into()
        })
    );
    assert_eq!(desktop_slash_command("/Review x", &review), None);
    assert_eq!(
        desktop_slash_command("/git/status --short", &["git/status"]),
        Some(DesktopSlash::Backend {
            command: "git/status".into(),
            arguments: "--short".into()
        })
    );
    assert_eq!(
        composer_slash("/git/status --short", &["git/status"]),
        SlashAction::Backend {
            name: "git/status".into(),
            args: "--short".into()
        }
    );
    assert_eq!(desktop_slash_command("/new", &["new"]), built_in("new"));
    for text in [
        "/review",
        "/unknown thing",
        "hello /new",
        "/",
        " /new",
        "/sleep",
        "/wake",
    ] {
        let commands: &[&str] = if text == "/unknown thing" {
            &review
        } else {
            &NONE
        };
        assert_eq!(desktop_slash_command(text, commands), None, "{text}");
    }
    assert_eq!(
        desktop_slash_command("/ui:foo bar", &["ui:foo"]),
        Some(DesktopSlash::Backend {
            command: "ui:foo".into(),
            arguments: "bar".into()
        })
    );
    assert_eq!(
        desktop_slash_command("/ns:sub:cmd", &["ns:sub:cmd"]),
        Some(DesktopSlash::Backend {
            command: "ns:sub:cmd".into(),
            arguments: String::new()
        })
    );
}

#[test]
fn composer_slash_routes_local_backend_and_prompt_text() {
    assert_eq!(composer_slash("/defer on", &NONE), local("defer", "on"));
    assert_eq!(composer_slash("/defer off", &NONE), local("defer", "off"));
    assert_eq!(composer_slash("/sleep", &NONE), SlashAction::Prompt);
    assert_eq!(composer_slash("/theme dark", &NONE), local("theme", "dark"));
    assert_eq!(composer_slash("/themes", &NONE), local("theme", ""));
    assert_eq!(composer_slash("/goal", &NONE), local("goal", ""));
    assert_eq!(
        composer_slash("/goal  ship it ", &NONE),
        local("goal", "ship it")
    );
    assert_eq!(composer_slash("/clear", &NONE), local("new", ""));
    assert_eq!(
        composer_slash("/review a", &["review"]),
        backend("review", "a")
    );
    assert_eq!(composer_slash("plain", &NONE), SlashAction::Prompt);
}

#[test]
fn slash_action_routes_local_backend_and_plain_prompts() {
    let locals = ["new", "theme", "compact"];
    let backends = ["review", "compact"];
    assert_eq!(
        slash_action("/theme dark", &locals, &backends),
        local("theme", "dark")
    );
    assert_eq!(
        slash_action("/compact", &locals, &backends),
        local("compact", "")
    );
    assert_eq!(
        slash_action("/review src/app.ts", &locals, &backends),
        backend("review", "src/app.ts")
    );
    for text in ["/unknown thing", "hello /theme", "/"] {
        assert_eq!(slash_action(text, &locals, &backends), SlashAction::Prompt);
    }
    assert_eq!(
        slash_action("/ui:foo go", &NONE, &["ui:foo"]),
        backend("ui:foo", "go")
    );
}

#[test]
fn composer_triggers_open_only_at_token_boundaries() {
    use TriggerKind::{Command, Mention, Skill};
    assert_eq!(composer_trigger("/mo", 3), trigger(Command, 0, "mo"));
    assert_eq!(composer_trigger("hello\n/ne", 9), trigger(Command, 6, "ne"));
    assert_eq!(composer_trigger("see https://x.dev/a", 19), None);
    assert_eq!(composer_trigger("a/b", 3), None);
    assert_eq!(composer_trigger(" /mo", 4), None);
    assert_eq!(
        composer_trigger("use $garm now", 9),
        trigger(Skill, 4, "garm")
    );
    assert_eq!(composer_trigger("cost is $5", 10), trigger(Skill, 8, "5"));
    assert_eq!(composer_trigger("mail a@b.co", 11), None);
    assert_eq!(
        composer_trigger("open @src/ap", 12),
        trigger(Mention, 5, "src/ap")
    );
    assert_eq!(composer_trigger("@", 1), trigger(Mention, 0, ""));
    assert_eq!(composer_trigger("/ui:", 4), trigger(Command, 0, "ui:"));
    assert_eq!(composer_trigger("/git/", 5), trigger(Command, 0, "git/"));
    assert_eq!(
        composer_trigger("/git/status", 11),
        trigger(Command, 0, "git/status")
    );
    assert_eq!(
        composer_trigger("/ui:foo", 7),
        trigger(Command, 0, "ui:foo")
    );
    assert_eq!(
        composer_trigger("/ns:sub:cmd", 11),
        trigger(Command, 0, "ns:sub:cmd")
    );
    assert_eq!(composer_trigger("/ui: foo", 8), None);
    assert_eq!(composer_trigger("plain text", 5), None);
    assert_eq!(composer_trigger("/mo", 2), trigger(Command, 0, "m"));
    assert_eq!(composer_trigger("/mo", 99), trigger(Command, 0, "mo"));
    assert_eq!(composer_trigger("", 0), None);
    assert_eq!(composer_trigger("é /x", 4), None);
    assert_eq!(composer_trigger("é\n/x", 5), trigger(Command, 3, "x"));
}

#[test]
fn insert_completion_replaces_the_trigger_span_and_reports_the_caret() {
    assert_eq!(
        insert_completion("open @sr please", 5, 8, "@src/app.ts "),
        ("open @src/app.ts  please".to_owned(), 17)
    );
    assert_eq!(
        insert_completion("@sr", 0, 3, "@src/"),
        ("@src/".to_owned(), 5)
    );
}

#[test]
fn composer_catalog_rows_follow_the_reference_validation() {
    let location = json!({"directory":"/work","project":{"id":"prj_a","directory":"/work"}});
    let commands = json!({"location":location,"data":[{"name":"review","description":"Review changes","template":"x"},{"name":"plain","template":"y"}]});
    let skills = json!({"location":location,"data":[{"id":"garm","name":"Garm","description":"Guard","slash":true,"autoinvoke":false}]});
    let catalog = project_catalog(Ok(commands.clone()), Ok(skills.clone()), "/work", None);
    assert_eq!(
        catalog
            .commands
            .iter()
            .map(|command| (command.name.as_str(), command.description.as_deref()))
            .collect::<Vec<_>>(),
        [("review", Some("Review changes")), ("plain", None)]
    );
    assert_eq!(catalog.skills[0].id, "garm");
    assert_eq!(catalog.command_error, None);
    assert_eq!(catalog.skill_error, None);
    let failed = project_catalog(Err(()), Ok(skills.clone()), "/work", None);
    assert!(failed.commands.is_empty());
    assert_eq!(
        failed.command_error.as_deref(),
        Some("Commands could not be read.")
    );
    assert_eq!(failed.skills.len(), 1);
    let elsewhere = project_catalog(Ok(commands.clone()), Err(()), "/other", None);
    assert_eq!(
        elsewhere.command_error.as_deref(),
        Some("The backend returned commands for a different location. Refresh to retry.")
    );
    assert_eq!(
        elsewhere.skill_error.as_deref(),
        Some("Skills could not be read.")
    );
    let invalid = json!({"location":location,"data":[{"name":"","template":"x"}]});
    assert_eq!(
        project_catalog(Ok(invalid), Ok(skills.clone()), "/work", None)
            .command_error
            .as_deref(),
        Some("The backend returned an invalid command. Refresh to retry.")
    );
    let long =
        json!({"location":location,"data":[{"id":"a","name":"n","description":"d".repeat(513)}]});
    assert_eq!(
        project_catalog(Ok(commands.clone()), Ok(long), "/work", None)
            .skill_error
            .as_deref(),
        Some("The backend returned an invalid skill. Refresh to retry.")
    );
    let envelope = json!({"location":location,"data":{}});
    assert_eq!(
        project_catalog(Ok(envelope), Ok(skills.clone()), "/work", None)
            .command_error
            .as_deref(),
        Some("The backend returned an invalid command list. Refresh to retry.")
    );
    let many: Vec<_> = (0..250)
        .map(|index| json!({"name":format!("c{index}"),"template":"t"}))
        .collect();
    let capped = project_catalog(
        Ok(json!({"location":location,"data":many})),
        Ok(skills.clone()),
        "/work",
        None,
    );
    assert_eq!(capped.commands.len(), 200);
    let copy = json!({"location":{"directory":"/work","workspaceID":"copy"},"data":[]});
    assert!(
        project_catalog(Ok(copy.clone()), Ok(copy.clone()), "/work", Some("copy"))
            .command_error
            .is_none()
    );
    assert!(
        project_catalog(Ok(copy.clone()), Ok(copy), "/work", None)
            .command_error
            .is_some()
    );
}

#[test]
fn completion_keys_move_choose_and_dismiss_like_the_reference() {
    let trigger = composer_trigger("/mo", 3);
    let mut completion = Completion::default();
    completion.update(trigger.as_ref());
    assert!(completion.is_open(trigger.as_ref()));
    assert_eq!(
        completion.key("ArrowDown", trigger.as_ref(), 3, false),
        Keyed::Handled
    );
    assert_eq!(completion.active, 1);
    assert_eq!(
        completion.key("ArrowUp", trigger.as_ref(), 3, false),
        Keyed::Handled
    );
    assert_eq!(
        completion.key("ArrowUp", trigger.as_ref(), 3, false),
        Keyed::Handled
    );
    assert_eq!(completion.active, 2);
    assert_eq!(
        completion.key("Tab", trigger.as_ref(), 3, false),
        Keyed::Choose(2)
    );
    assert_eq!(
        completion.key("Enter", trigger.as_ref(), 3, true),
        Keyed::Pass
    );
    let narrowed = composer_trigger("/mod", 4);
    completion.update(narrowed.as_ref());
    assert_eq!(completion.active, 0);
    assert_eq!(
        completion.key("Enter", narrowed.as_ref(), 0, false),
        Keyed::Handled
    );
    assert!(!completion.is_open(narrowed.as_ref()));
    assert_eq!(
        completion.key("Enter", narrowed.as_ref(), 0, false),
        Keyed::Pass
    );
    let next = composer_trigger("/mode", 5);
    completion.update(next.as_ref());
    assert!(!completion.is_open(next.as_ref()));
    let other = composer_trigger("x\n/m", 4);
    completion.update(other.as_ref());
    assert!(completion.is_open(other.as_ref()));
    assert_eq!(
        completion.key("Escape", other.as_ref(), 2, false),
        Keyed::Handled
    );
    assert!(!completion.is_open(other.as_ref()));
    assert_eq!(completion.key("ArrowDown", None, 2, false), Keyed::Pass);
    let skill = composer_trigger("$g", 2);
    completion.update(skill.as_ref());
    completion.chosen(skill.as_ref());
    assert!(!completion.is_open(skill.as_ref()));
    completion.update(None);
    completion.update(skill.as_ref());
    assert!(completion.is_open(skill.as_ref()));
}

#[test]
fn completion_status_explains_missing_suggestions() {
    let command = composer_trigger("/zz", 3).unwrap();
    let skill = composer_trigger("$zz", 3).unwrap();
    let unavailable = Some("Suggestions unavailable — plain text still sends.");
    let ready = project_catalog(
        Ok(json!({"location":{"directory":"/w"},"data":[]})),
        Err(()),
        "/w",
        None,
    );
    assert_eq!(
        completion_status(&command, 1, CatalogRead::Loading, false),
        None
    );
    assert_eq!(
        completion_status(&command, 0, CatalogRead::Failed, false),
        Some("Commands unavailable — retry before sending.")
    );
    assert_eq!(
        completion_status(&command, 0, CatalogRead::Loading, false),
        Some("Gathering commands…")
    );
    assert_eq!(
        completion_status(&skill, 0, CatalogRead::Loading, false),
        Some("Finding suggestions…")
    );
    assert_eq!(
        completion_status(&skill, 0, CatalogRead::Ready(&ready), false),
        unavailable
    );
    assert_eq!(
        completion_status(&command, 0, CatalogRead::Ready(&ready), false),
        Some("Nothing matches")
    );
}

#[test]
fn utf16_carets_map_to_byte_offsets_and_back() {
    let text = "é😀/x";
    assert_eq!(byte_offset(text, 0), 0);
    assert_eq!(byte_offset(text, 1), 2);
    assert_eq!(byte_offset(text, 3), 6);
    assert_eq!(byte_offset(text, 2), 2);
    assert_eq!(byte_offset(text, 99), text.len());
    assert_eq!(utf16_offset(text, 6), 3);
    assert_eq!(utf16_offset(text, text.len()), 5);
}

#[test]
fn mention_status_reports_failed_file_search_only_without_agents() {
    let mention = composer_trigger("@zz", 3).unwrap();
    let unavailable = Some("Suggestions unavailable — plain text still sends.");
    let listing = || Ok(json!({"location":{"directory":"/w"},"data":[]}));
    let empty =
        project_catalog(listing(), listing(), "/w", None).with_agents(listing(), "/w", None);
    let agents = empty.clone().with_agents(
        Ok(json!({"location":{"directory":"/w"},"data":[{"id":"build","name":"build","mode":"primary","hidden":false}]})),
        "/w",
        None,
    );
    assert_eq!(
        completion_status(&mention, 0, CatalogRead::Loading, false),
        Some("Finding suggestions…")
    );
    assert_eq!(
        completion_status(&mention, 0, CatalogRead::Loading, true),
        unavailable
    );
    assert_eq!(
        completion_status(&mention, 0, CatalogRead::Ready(&empty), true),
        unavailable
    );
    assert_eq!(
        completion_status(&mention, 0, CatalogRead::Ready(&agents), true),
        Some("Nothing matches")
    );
    assert_eq!(
        completion_status(&mention, 0, CatalogRead::Ready(&empty), false),
        Some("Nothing matches")
    );
}

#[test]
fn agent_catalog_hides_hidden_agents_and_rejects_invalid_rows() {
    let base = project_catalog(Err(()), Err(()), "/w", None);
    let row = |name: &str, mode: &str, hidden: bool| json!({"id":name,"name":name,"mode":mode,"hidden":hidden,"description":format!("{name} agent")});
    let catalog = base.clone().with_agents(
        Ok(json!({"location":{"directory":"/w"},"data":[row("build","primary",false),row("secret","all",true),row("review","subagent",false)]})),
        "/w",
        None,
    );
    assert_eq!(
        catalog
            .agents
            .iter()
            .map(|agent| (agent.name.as_str(), agent.mode.as_str()))
            .collect::<Vec<_>>(),
        [("build", "primary"), ("review", "subagent")]
    );
    assert_eq!(catalog.agent_error, None);
    let invalid = base.clone().with_agents(
        Ok(json!({"location":{"directory":"/w"},"data":[row("build","other",false)]})),
        "/w",
        None,
    );
    assert!(invalid.agents.is_empty());
    assert_eq!(
        invalid.agent_error.as_deref(),
        Some("The backend returned an invalid agent. Refresh to retry.")
    );
    let elsewhere = base.clone().with_agents(
        Ok(json!({"location":{"directory":"/other"},"data":[]})),
        "/w",
        None,
    );
    assert_eq!(
        elsewhere.agent_error.as_deref(),
        Some("The backend returned agents for a different location. Refresh to retry.")
    );
    let many: Vec<_> = (0..120)
        .map(|index| row(&format!("a{index}"), "all", index % 10 == 0))
        .collect();
    let capped = base.with_agents(
        Ok(json!({"location":{"directory":"/w"},"data":many})),
        "/w",
        None,
    );
    assert_eq!(capped.agents.len(), 100);
    assert_eq!(capped.agents[0].name, "a1");
}

#[test]
fn file_entries_are_relative_typed_bounded_and_location_checked() {
    use slash::{FileEntry, file_entries, file_query_problem};
    let listed = file_entries(
        Ok(
            json!({"location":{"directory":"/w","workspaceID":"copy"},"data":[{"path":"src","type":"directory"},{"path":"src/main.rs","type":"file"}]}),
        ),
        "/w",
        Some("copy"),
    );
    assert_eq!(
        listed,
        Ok(vec![
            FileEntry {
                path: "src".into(),
                directory: true
            },
            FileEntry {
                path: "src/main.rs".into(),
                directory: false
            },
        ])
    );
    for bad in [
        json!({"path":"/etc/passwd","type":"file"}),
        json!({"path":"a/../b","type":"file"}),
        json!({"path":"","type":"file"}),
        json!({"path":"a","type":"symlink"}),
        json!({"path":"x".repeat(1025),"type":"file"}),
    ] {
        assert_eq!(
            file_entries(
                Ok(json!({"location":{"directory":"/w"},"data":[bad]})),
                "/w",
                None
            ),
            Err("The backend returned an invalid file entry. Refresh to retry.")
        );
    }
    assert_eq!(
        file_entries(Ok(json!({"location":{"directory":"/w"}})), "/w", None),
        Err("The backend returned an invalid file list. Refresh to retry.")
    );
    assert_eq!(
        file_entries(
            Ok(json!({"location":{"directory":"/w"},"data":[]})),
            "/w",
            Some("copy")
        ),
        Err("The backend returned file for a different location. Refresh to retry.")
    );
    assert_eq!(
        file_entries(Err(()), "/w", None),
        Err("Files could not be read. Plain text still sends.")
    );
    let many: Vec<_> = (0..60)
        .map(|index| json!({"path":format!("f{index}"),"type":"file"}))
        .collect();
    assert_eq!(
        file_entries(
            Ok(json!({"location":{"directory":"/w"},"data":many})),
            "/w",
            None
        )
        .unwrap()
        .len(),
        50
    );
    assert_eq!(file_query_problem("src"), None);
    assert_eq!(file_query_problem(&"é".repeat(256)), None);
    assert_eq!(
        file_query_problem(&"é".repeat(257)),
        Some("Invalid file search.")
    );
    assert_eq!(file_query_problem("a\0b"), Some("Invalid file search."));
}

#[test]
fn mention_suggestions_list_files_then_agents_and_record_picks() {
    use slash::{CatalogAgent, FileEntry, MentionPick, SuggestionKind, mention_suggestions};
    let entries = [
        FileEntry {
            path: "src".into(),
            directory: true,
        },
        FileEntry {
            path: "src/main.rs".into(),
            directory: false,
        },
    ];
    let agent = |name: &str, description: &str| CatalogAgent {
        id: name.into(),
        name: name.into(),
        mode: "all".into(),
        description: Some(description.into()),
    };
    let agents = [agent("build", "Builds code"), agent("plan", "Plans work")];
    let items = mention_suggestions("", "/work/", &entries, &agents);
    assert_eq!(
        items
            .iter()
            .map(|item| (
                item.kind,
                item.label.as_str(),
                item.insert.as_str(),
                item.keep_open
            ))
            .collect::<Vec<_>>(),
        [
            (SuggestionKind::Directory, "@src", "@src/", true),
            (SuggestionKind::File, "@src/main.rs", "@src/main.rs ", false),
            (SuggestionKind::Agent, "@build", "@build ", false),
            (SuggestionKind::Agent, "@plan", "@plan ", false),
        ]
    );
    assert_eq!(items[0].pick, None);
    assert_eq!(
        items[1].pick,
        Some(MentionPick::File {
            display: "@src/main.rs".into(),
            uri: "file:///work/src/main.rs".into()
        })
    );
    assert_eq!(
        items[2].pick,
        Some(MentionPick::Agent {
            display: "@build".into(),
            name: "build".into()
        })
    );
    assert_eq!(items[3].description.as_deref(), Some("Plans work"));
    let work = mention_suggestions("WORK", "/work", &entries, &agents);
    assert_eq!(
        work.iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>(),
        ["@src", "@src/main.rs", "@plan"]
    );
    assert_eq!(
        mention_suggestions("b", "", &entries, &agents)
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>(),
        ["@build"]
    );
    let many: Vec<_> = (0..20)
        .map(|index| FileEntry {
            path: format!("f{index}"),
            directory: false,
        })
        .collect();
    assert_eq!(mention_suggestions("", "/w", &many, &agents).len(), 14);
    let text = "see @sr";
    let trigger = composer_trigger(text, text.len()).unwrap();
    assert_eq!(trigger.kind, TriggerKind::Mention);
    assert_eq!(trigger.query, "sr");
    assert!(slash::composer_suggestions(&trigger, &[], &[]).is_empty());
    assert_eq!(
        insert_completion(text, trigger.start, text.len(), &items[0].insert),
        ("see @src/".to_owned(), 9)
    );
}

#[test]
fn mention_payload_places_each_pick_in_utf16_order() {
    use slash::{MentionPick, mention_payload};
    let file = MentionPick::File {
        display: "@a.rs".into(),
        uri: "file:///w/src/a.rs".into(),
    };
    let agent = MentionPick::Agent {
        display: "@build".into(),
        name: "build".into(),
    };
    let missing = MentionPick::Agent {
        display: "@gone".into(),
        name: "gone".into(),
    };
    let text = "é @a.rs then @build and @a.rs";
    let (files, agents) = mention_payload(text, &[file.clone(), agent, file, missing]);
    assert_eq!(
        files
            .iter()
            .map(|file| (file.name.as_str(), file.mention.start, file.mention.end))
            .collect::<Vec<_>>(),
        [("a.rs", 2, 7), ("a.rs", 24, 29)]
    );
    assert_eq!(files[0].uri, "file:///w/src/a.rs");
    assert_eq!(agents.len(), 1);
    assert_eq!(
        (
            agents[0].name.as_str(),
            agents[0].mention.start,
            agents[0].mention.text.as_str()
        ),
        ("build", 13, "@build")
    );
}

#[test]
fn prompt_mentions_use_the_bun_parts_and_reject_invalid_picks() {
    use slash::{MentionPick, prompt_mentions};
    let file = MentionPick::File {
        display: "@a.rs".into(),
        uri: "file:///w/src/a.rs".into(),
    };
    let agent = MentionPick::Agent {
        display: "@build".into(),
        name: "build".into(),
    };
    let text = "😀 @a.rs then @build";
    assert_eq!(
        prompt_mentions(text, &[file.clone(), agent.clone()]),
        Ok((
            vec![
                json!({"uri":"file:///w/src/a.rs","name":"a.rs","mention":{"start":3,"end":8,"text":"@a.rs"}})
            ],
            vec![json!({"name":"build","mention":{"start":14,"end":20,"text":"@build"}})]
        ))
    );
    assert_eq!(
        prompt_mentions("plain", &[file, agent]),
        Ok((vec![], vec![]))
    );
    for pick in [
        MentionPick::Agent {
            display: "@build".into(),
            name: "two words".into(),
        },
        MentionPick::File {
            display: "@build".into(),
            uri: "https://example.test/build".into(),
        },
        MentionPick::File {
            display: "@build".into(),
            uri: "file://user@localhost/build".into(),
        },
        MentionPick::File {
            display: "@build".into(),
            uri: "file:///w/a\u{1}b".into(),
        },
        MentionPick::File {
            display: format!("@{}", "a".repeat(300)),
            uri: "file:///w/long".into(),
        },
    ] {
        let text = format!("{} here", pick.display());
        assert_eq!(
            prompt_mentions(&text, &[pick]),
            Err("Invalid message."),
            "{text}"
        );
    }
    let many: Vec<_> = (0..21)
        .map(|_| MentionPick::Agent {
            display: "@build".into(),
            name: "build".into(),
        })
        .collect();
    assert_eq!(
        prompt_mentions(&"@build ".repeat(21), &many),
        Err("Invalid message.")
    );
}

#[test]
fn local_filter_is_immediate_with_a_full_command_catalog() {
    let rows: Vec<_> = (0..200)
        .map(|i| json!({"name":format!("dev:{i}"),"template":"hidden"}))
        .collect();
    let catalog = project_catalog(
        Ok(json!({"location":{"directory":"/work"},"data":rows})),
        Err(()),
        "/work",
        None,
    );
    let start = std::time::Instant::now();
    let goal = composer_suggestions(&composer_trigger("/goa", 4).unwrap(), &[], &[]);
    let matches = composer_suggestions(
        &composer_trigger("/dev:199", 8).unwrap(),
        &catalog.commands,
        &[],
    );
    let elapsed = start.elapsed();
    eprintln!("local + cached command filter: {elapsed:?}");
    assert!(elapsed < std::time::Duration::from_millis(16));
    assert!(goal.iter().any(|item| item.label == "/goal"));
    assert_eq!(matches[0].label, "/dev:199");
    assert_eq!(
        completion_status(
            &composer_trigger("/zz", 3).unwrap(),
            0,
            CatalogRead::Ready(&ComposerCatalog {
                command_error: Some("failed".into()),
                ..Default::default()
            }),
            false
        ),
        Some("Commands unavailable — retry before sending.")
    );
}

#[test]
fn slash_skill_completion_defers_to_configured_commands() {
    let skills = vec![slash::CatalogSkill {
        id: "dev:lint".into(),
        name: "lint".into(),
        description: None,
        slash: true,
    }];
    let trigger = composer_trigger("/dev:lint", 9).unwrap();
    assert!(slash::skill_match("/dev:lint", &skills).is_some());
    assert_eq!(
        slash::skill_action("/dev:lint", &skills),
        Some(SlashAction::Skill("dev:lint".into()))
    );
    assert_eq!(
        composer_suggestions(&trigger, &[], &skills)[0].kind,
        slash::SuggestionKind::Skill
    );
    let commands = vec![slash::CatalogCommand {
        name: "dev:lint".into(),
        description: None,
    }];
    let matches = composer_suggestions(&trigger, &commands, &skills);
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].kind, slash::SuggestionKind::Backend);
}
