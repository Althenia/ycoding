use crate::{ui, view};

use ui::SessionRow;
use view::{
    RailFilter, RailGroup, RailKey, RailState, rail, rail_groups, search_term, workspace_base,
};

fn row(id: &str) -> SessionRow {
    SessionRow {
        id: id.into(),
        title: id.into(),
        directory: None,
        parent_id: None,
        origin: None,
        activity: 0,
        archived: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: false,
        waiting: false,
    }
}
fn shape(groups: &[RailGroup<'_>]) -> Vec<(RailKey, Vec<String>)> {
    groups
        .iter()
        .map(|group| {
            (
                group.key,
                group.rows.iter().map(|row| row.id.clone()).collect(),
            )
        })
        .collect()
}
fn ids(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn rail_groups_place_a_session_in_the_first_matching_group() {
    let rows = [
        SessionRow {
            activity: 5,
            ..row("recent")
        },
        SessionRow {
            activity: 1,
            pinned: true,
            ..row("pin")
        },
        SessionRow {
            activity: 2,
            pinned: true,
            running: true,
            ..row("run")
        },
        SessionRow {
            activity: 3,
            pinned: true,
            running: true,
            waiting: true,
            ..row("need")
        },
        SessionRow {
            activity: 4,
            archived: true,
            ..row("old")
        },
        SessionRow {
            activity: 4,
            pinned: true,
            archived: true,
            ..row("oldpin")
        },
    ];
    let grouped = rail_groups(&rows);
    assert_eq!(
        shape(&grouped.groups),
        [
            (RailKey::Needs, ids(&["need"])),
            (RailKey::Running, ids(&["run"])),
            (RailKey::Pinned, ids(&["pin"])),
            (RailKey::Recent, ids(&["recent"])),
        ]
    );
    assert_eq!(
        grouped
            .groups
            .iter()
            .map(|group| group.key.label())
            .collect::<Vec<_>>(),
        ["Needs action", "Running", "Pinned", "Recent"]
    );
    assert_eq!(grouped.archived, 2);
    let idle: Vec<_> = rows[..2].to_vec();
    assert_eq!(
        rail_groups(&idle)
            .groups
            .iter()
            .map(|group| group.key)
            .collect::<Vec<_>>(),
        [RailKey::Pinned, RailKey::Recent]
    );
}

#[test]
fn a_subagent_lifts_its_root_and_rows_order_by_activity_then_id() {
    let rows = [
        SessionRow {
            activity: 5,
            ..row("root")
        },
        SessionRow {
            parent_id: Some("root".into()),
            ordinary: false,
            activity: 9,
            running: true,
            ..row("child")
        },
        SessionRow {
            activity: 5,
            ..row("b")
        },
        SessionRow {
            activity: 5,
            ..row("a")
        },
    ];
    assert_eq!(
        shape(&rail_groups(&rows).groups),
        [
            (RailKey::Running, ids(&["root"])),
            (RailKey::Recent, ids(&["a", "b"])),
        ]
    );
    let mut waiting = rows.clone();
    waiting[1].waiting = true;
    assert_eq!(
        shape(&rail_groups(&waiting).groups)[0],
        (RailKey::Needs, ids(&["root"]))
    );
}

#[test]
fn archived_sessions_that_need_action_or_run_are_still_shown() {
    let rows = [
        SessionRow {
            archived: true,
            waiting: true,
            ..row("need")
        },
        SessionRow {
            archived: true,
            running: true,
            ..row("run")
        },
        SessionRow {
            archived: true,
            ..row("quiet")
        },
    ];
    let grouped = rail_groups(&rows);
    assert_eq!(
        shape(&grouped.groups),
        [
            (RailKey::Needs, ids(&["need"])),
            (RailKey::Running, ids(&["run"])),
        ]
    );
    assert_eq!(grouped.archived, 1);
}

#[test]
fn a_child_whose_parent_is_not_loaded_stays_out_of_ordinary_groups() {
    let child = SessionRow {
        parent_id: Some("missing".into()),
        ordinary: false,
        ..row("child")
    };
    assert!(rail_groups(std::slice::from_ref(&child)).groups.is_empty());
    let running = SessionRow {
        running: true,
        ..child
    };
    assert!(rail_groups(&[running]).groups.is_empty());
}

#[test]
fn search_is_trimmed_and_limited_to_256_utf8_bytes() {
    let limit = "Search is limited to 256 bytes. Shorten it.";
    assert_eq!(search_term("  abc  "), Ok("abc".into()));
    assert_eq!(search_term("   "), Ok(String::new()));
    assert_eq!(search_term("\t\n abc \n\t"), Ok("abc".into()));
    assert_eq!(search_term("a\tb"), Ok("a\tb".into()));
    assert_eq!(search_term(&"a".repeat(256)), Ok("a".repeat(256)));
    assert_eq!(
        search_term(&format!(" {} ", "a".repeat(256))),
        Ok("a".repeat(256))
    );
    assert_eq!(search_term(&"a".repeat(257)), Err(limit));
    assert_eq!(search_term(&"é".repeat(129)), Err(limit));
    assert_eq!(search_term(&"é".repeat(128)), Ok("é".repeat(128)));
    assert!(search_term(&format!("{}a", "€".repeat(85))).is_ok());
    assert!(search_term(&format!("{}é", "€".repeat(85))).is_err());
    assert!(search_term(&"😀".repeat(64)).is_ok());
    assert!(search_term(&format!("{}a", "😀".repeat(64))).is_err());
}

fn populated() -> Vec<SessionRow> {
    vec![
        SessionRow {
            directory: Some("/work/alpha/".into()),
            activity: 4,
            waiting: true,
            ..row("need")
        },
        SessionRow {
            directory: Some("/work/beta".into()),
            activity: 3,
            running: true,
            ..row("run")
        },
        SessionRow {
            directory: Some("/".into()),
            activity: 2,
            pinned: true,
            ..row("pin")
        },
        SessionRow {
            activity: 1,
            status_known: false,
            ..row("quiet")
        },
        SessionRow {
            archived: true,
            ..row("gone")
        },
    ]
}

#[test]
fn workspace_base_reads_folder_names_for_rail_titles() {
    assert_eq!(workspace_base("/tmp/project"), "project");
    assert_eq!(workspace_base("/tmp/project/"), "project");
    assert_eq!(workspace_base("/"), "Root (/)");
    assert_eq!(workspace_base(""), "Root (/)");
}

#[test]
fn the_rail_labels_rows_counts_filters_and_reports_hidden_archives() {
    let rows = populated();
    let all = rail(&rows, false, RailFilter::All);
    let sections: Vec<_> = all
        .sections
        .iter()
        .map(|section| {
            (
                section.key.label(),
                section
                    .entries
                    .iter()
                    .map(|entry| (entry.row.id.as_str(), entry.state, entry.label.as_str()))
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    assert_eq!(
        sections,
        [
            (
                "Needs action",
                vec![("need", RailState::Waiting, "need, alpha, Waiting")]
            ),
            (
                "Running",
                vec![("run", RailState::Running, "run, beta, Running")]
            ),
            (
                "Pinned",
                vec![("pin", RailState::Idle, "pin, Root (/), Idle")]
            ),
            (
                "Recent",
                vec![(
                    "quiet",
                    RailState::Unknown,
                    "quiet, Root (/), Status unknown"
                )]
            ),
        ]
    );
    assert_eq!(
        all.counts,
        [
            (RailFilter::All, 4),
            (RailFilter::Waiting, 1),
            (RailFilter::Running, 1),
            (RailFilter::Idle, 1),
        ]
    );
    assert_eq!(
        all.counts
            .map(|(filter, count)| format!("{} {count}", filter.label())),
        ["All 4", "Waiting 1", "Running 1", "Idle 1"]
    );
    assert_eq!(all.empty, None);
    assert_eq!(
        all.archived.as_deref(),
        Some("1 archived Session is hidden.")
    );
    let idle = rail(&rows, false, RailFilter::Idle);
    assert_eq!(idle.sections.len(), 1);
    assert_eq!(idle.sections[0].key, RailKey::Pinned);
    assert_eq!(idle.counts, all.counts);
    let mut more = rows.clone();
    more.push(SessionRow {
        archived: true,
        ..row("gone-too")
    });
    assert_eq!(
        rail(&more, false, RailFilter::All).archived.as_deref(),
        Some("2 archived Sessions are hidden.")
    );
}

#[test]
fn the_rail_explains_each_empty_state() {
    assert_eq!(
        rail(&[], false, RailFilter::All).empty,
        Some("No Sessions in this backend.")
    );
    assert_eq!(
        rail(&[], true, RailFilter::Waiting).empty,
        Some("No Sessions match your search.")
    );
    let archived = [SessionRow {
        archived: true,
        ..row("gone")
    }];
    let hidden = rail(&archived, false, RailFilter::All);
    assert_eq!(hidden.empty, Some("No Sessions to show."));
    assert_eq!(
        hidden.archived.as_deref(),
        Some("1 archived Session is hidden.")
    );
    let quiet = [row("quiet")];
    assert_eq!(
        rail(&quiet, false, RailFilter::Running).empty,
        Some("No Sessions match this filter.")
    );
    assert!(rail(&quiet, false, RailFilter::Running).sections.is_empty());
    assert_eq!(rail(&quiet, true, RailFilter::Idle).empty, None);
}

#[test]
fn filter_buttons_show_short_text_full_labels_and_the_pressed_filter() {
    let rows = populated();
    let current = rail(&rows, false, RailFilter::Running);
    let buttons = view::filter_buttons(&current, RailFilter::Running);
    assert_eq!(
        buttons
            .iter()
            .map(|button| (button.text.as_str(), button.label.as_str(), button.pressed))
            .collect::<Vec<_>>(),
        [
            ("All 4", "All 4", false),
            ("Wait 1", "Waiting 1", false),
            ("Run 1", "Running 1", true),
            ("Idle 1", "Idle 1", false),
        ]
    );
}

#[test]
fn the_pin_toggle_names_its_row_and_reports_the_outcome() {
    let pinned = SessionRow {
        pinned: true,
        ..row("pin")
    };
    let plain = row("plain");
    assert_eq!(view::pin_label(&pinned), "Unpin pin");
    assert_eq!(view::pin_label(&plain), "Pin plain");
    assert_eq!(
        view::pin_intent(7, &plain),
        ui::Intent::Pin {
            revision: 7,
            session_id: "plain".into(),
            pinned: true
        }
    );
    assert_eq!(
        view::pin_intent(7, &pinned),
        ui::Intent::Pin {
            revision: 7,
            session_id: "pin".into(),
            pinned: false
        }
    );
    assert_eq!(
        view::pin_outcome("plain", true, Ok(())),
        ui::Note {
            text: "Pinned plain.".into(),
            failed: false
        }
    );
    assert_eq!(
        view::pin_outcome("pin", false, Ok(())).text,
        "Unpinned pin."
    );
    assert_eq!(
        view::pin_outcome("pin", true, Err("Session changed.".into())),
        ui::Note {
            text: "Session changed.".into(),
            failed: true
        }
    );
    assert_eq!(
        view::pin_outcome("pin", true, Err(String::new())).text,
        view::PIN_FAILED
    );
    assert_eq!(
        view::PIN_FAILED,
        "The pin change was not confirmed. Check the list."
    );
}

#[test]
fn the_rail_footer_and_read_states_match_the_reference_text() {
    assert_eq!(view::rail_footer(3, false, false), None);
    assert_eq!(
        view::rail_footer(3, true, false),
        Some(("3 loaded · more".to_owned(), "Load more"))
    );
    assert_eq!(
        view::rail_footer(3, true, true),
        Some(("3 loaded · more".to_owned(), "Loading…"))
    );
    let page = ui::AtRevision {
        revision: 2,
        value: ui::SessionPage::default(),
    };
    assert_eq!(
        view::rail_status(&ui::Read::Loading, Some(2)),
        Err("Loading Sessions…")
    );
    assert_eq!(
        view::rail_status(
            &ui::Read::<ui::AtRevision<ui::SessionPage>>::Failed("x".into()),
            Some(2)
        ),
        Err("Sessions could not be read. Check the connection and refresh.")
    );
    assert_eq!(
        view::rail_status(&ui::Read::Ready(page.clone()), Some(3)),
        Err("Loading Sessions…")
    );
    assert_eq!(
        view::rail_status(&ui::Read::Ready(page.clone()), Some(2)),
        Ok(&page.value)
    );
    assert_eq!(
        view::rail_status(
            &ui::Read::<ui::AtRevision<ui::SessionPage>>::Unavailable,
            None
        ),
        Err("Loading Sessions…")
    );
    assert_eq!(view::rail_toggle_label(false), "Hide session list");
    assert_eq!(view::rail_toggle_label(true), "Show session list");
}

#[test]
fn session_row_and_rail_include_dots_executor_and_exclude_dots_unattributed() {
    use crate::workspace::{CacheTokens, SessionItem, Tokens};

    let item = |id: &str, title: &str, origin: Option<&str>, updated: f64| SessionItem {
        id: id.into(),
        parent_id: None,
        title: title.into(),
        directory: "/work/alpha".into(),
        updated,
        active: None,
        archived: None,
        pinned: None,
        agent: None,
        origin: origin.map(str::to_owned),
        model: None,
        tokens: Tokens {
            input: 0.0,
            output: 0.0,
            reasoning: 0.0,
            cache: CacheTokens {
                read: 0.0,
                write: 0.0,
            },
        },
        cost: 0.0,
        revert: None,
    };

    let executor = crate::application::session_row(item(
        "ses_exec",
        "Dots · unattributed",
        Some("dots-executor"),
        30.0,
    ));
    let unattributed = crate::application::session_row(item(
        "ses_unattr",
        "Ordinary title",
        Some("dots-unattributed"),
        20.0,
    ));
    let ordinary_titled =
        crate::application::session_row(item("ses_plain", "Dots · unattributed", None, 10.0));

    assert!(executor.ordinary);
    assert_eq!(executor.origin.as_deref(), Some("dots-executor"));
    assert!(!unattributed.ordinary);
    assert_eq!(unattributed.origin.as_deref(), Some("dots-unattributed"));
    assert!(ordinary_titled.ordinary);
    assert_eq!(ordinary_titled.origin, None);

    let rows = [executor, unattributed, ordinary_titled];
    let grouped = rail_groups(&rows);
    assert_eq!(
        shape(&grouped.groups),
        [(RailKey::Recent, ids(&["ses_exec", "ses_plain"]))]
    );

    let rendered = rail(&rows, false, RailFilter::All);
    assert_eq!(rendered.sections.len(), 1);
    assert_eq!(
        rendered.sections[0]
            .entries
            .iter()
            .map(|entry| (entry.row.id.as_str(), entry.row.origin.as_deref()))
            .collect::<Vec<_>>(),
        [("ses_exec", Some("dots-executor")), ("ses_plain", None)]
    );
    assert_eq!(rendered.counts[0], (RailFilter::All, 2));

    let forced_unattributed = SessionRow {
        origin: Some("dots-unattributed".into()),
        ordinary: true,
        ..row("ses_forced_unattr")
    };
    assert!(
        rail_groups(std::slice::from_ref(&forced_unattributed))
            .groups
            .is_empty()
    );
    assert!(
        rail(&[forced_unattributed], false, RailFilter::All)
            .sections
            .is_empty()
    );
}
