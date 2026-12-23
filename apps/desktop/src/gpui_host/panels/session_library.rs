use gpui::{FontWeight, ScrollHandle};

use super::*;

pub(in crate::gpui_host) const RAIL_SEARCH_FIELD: &str = "session-library-rail-search";
const STATUS_LABELS: [&str; 5] = ["All", "Waiting", "Running", "Idle", "Unknown"];
const SESSION_LIBRARY_SCREEN_ID: usize = 71;
const NARROW_BREAKPOINT: f32 = 760.;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum LibraryView {
    #[default]
    Recent,
    Archived,
    Removed,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct LibraryFilter {
    pub(crate) status: usize,
    pub(crate) view: LibraryView,
    pub(crate) current_repo: bool,
    pub(crate) rail_open: bool,
}

impl LibraryFilter {
    pub(crate) fn with_status(self, status: usize) -> Self {
        Self {
            status: status.min(STATUS_LABELS.len() - 1),
            ..self
        }
    }

    pub(crate) fn with_view(self, view: LibraryView) -> Self {
        Self { view, ..self }
    }

    pub(crate) fn with_current_repo(self, current_repo: bool) -> Self {
        Self {
            current_repo,
            ..self
        }
    }

    pub(crate) fn with_rail_open(self, rail_open: bool) -> Self {
        Self { rail_open, ..self }
    }

    pub(crate) fn toggle_rail(self) -> Self {
        self.with_rail_open(!self.rail_open)
    }
}

pub(super) struct LibraryInputs<'a> {
    pub(super) state: &'a State,
    pub(super) filter: LibraryFilter,
    pub(super) pin_mode: bool,
    pub(super) sender: &'a Sender<Action>,
    pub(super) palette: ShellPalette,
    pub(super) search: Option<AnyElement>,
    pub(super) rail_search: Option<AnyElement>,
    pub(super) rail_query: &'a str,
    pub(super) draft_directory: Option<&'a str>,
    pub(super) viewport_width: f32,
}

fn current_repo_directory<'a>(
    state: &'a State,
    draft_directory: Option<&'a str>,
) -> Option<&'a str> {
    state
        .chat
        .session
        .as_ref()
        .and_then(|row| row.directory.as_deref())
        .or_else(|| {
            state
                .opened_directory
                .as_ref()
                .map(|dir| dir.value.path.as_str())
        })
        .or(draft_directory)
        .filter(|dir| !dir.trim().is_empty())
}

fn rail_pages(query: &str, current: usize) -> Vec<&'static screen_index::ScreenEntry> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return screen_index::GROUPS
            .iter()
            .filter(|group| {
                matches!(group.title, "Access & navigation" | "Session tools")
                    || group.items.iter().any(|entry| entry.id == current)
            })
            .flat_map(|group| group.items.iter())
            .collect();
    }
    screen_index::GROUPS
        .iter()
        .flat_map(|group| group.items.iter())
        .filter(|entry| {
            entry.label.to_lowercase().contains(&needle)
                || entry.group.to_lowercase().contains(&needle)
        })
        .collect()
}

fn connection_context_label(connection: &ui::Connection) -> Option<&'static str> {
    match connection.mode {
        Some(ui::Mode::Own) => Some("Local machine"),
        Some(ui::Mode::Shared) => Some("Shared runtime"),
        None => None,
    }
}

fn row_group_key(row: &ui::SessionRow) -> view::RailKey {
    if row.waiting {
        view::RailKey::Needs
    } else if row.running {
        view::RailKey::Running
    } else if row.pinned {
        view::RailKey::Pinned
    } else {
        view::RailKey::Recent
    }
}

fn group_active_rows<'a>(
    rows: &[&'a ui::SessionRow],
) -> Vec<(view::RailKey, Vec<&'a ui::SessionRow>)> {
    let mut grouped: [(view::RailKey, Vec<&'a ui::SessionRow>); 4] = [
        (view::RailKey::Needs, Vec::new()),
        (view::RailKey::Running, Vec::new()),
        (view::RailKey::Pinned, Vec::new()),
        (view::RailKey::Recent, Vec::new()),
    ];
    for &row in rows {
        grouped[row_group_key(row) as usize].1.push(row);
    }
    grouped
        .into_iter()
        .filter(|(_, items)| !items.is_empty())
        .collect()
}

fn rail_row_of(query: &str, current: usize) -> Option<usize> {
    let pages = rail_pages(query, current);
    let position = pages.iter().position(|entry| entry.id == current)?;
    let mut groups: Vec<_> = pages[..=position].iter().map(|entry| entry.group).collect();
    groups.dedup();
    Some(position + groups.len())
}

pub(super) fn coordination_rail(
    rail_search: AnyElement,
    rail_query: &str,
    current: usize,
    sender: &Sender<Action>,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let width = f32::from(window.viewport_size().width);
    if width > 0. && width < NARROW_BREAKPOINT {
        return None;
    }
    let row = rail_row_of(rail_query, current);
    let scroll = window
        .use_keyed_state(("coordination-rail", current), cx, |window, cx| {
            let scroll = ScrollHandle::new();
            if let Some(row) = row {
                scroll.scroll_to_item(row);
                office::begin_rail_on_whole_row(scroll.clone(), window, cx);
            }
            scroll
        })
        .read(cx)
        .clone();
    let rail = render_tools_rail(
        Some(rail_search),
        rail_query,
        false,
        (current, Some(&scroll)),
        sender,
        palette,
    );
    Some(rail.into_any_element())
}

fn render_tools_rail(
    rail_search: Option<AnyElement>,
    rail_query: &str,
    narrow: bool,
    (current, scroll): (usize, Option<&ScrollHandle>),
    sender: &Sender<Action>,
    palette: ShellPalette,
) -> impl IntoElement {
    let mut nav = div()
        .id("session-library-navigation")
        .debug_selector(|| "session-library-navigation".into())
        .role(Role::Group)
        .aria_label("Session tools navigation")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .when_some(scroll, |nav, scroll| nav.track_scroll(scroll))
        .gap(px(2.));
    let mut current_group = None;
    for entry in rail_pages(rail_query, current) {
        if current_group != Some(entry.group) {
            current_group = Some(entry.group);
            nav = nav.child(
                div()
                    .flex_none()
                    .mt(px(14.))
                    .mb(px(6.))
                    .px(px(10.))
                    .font_family(MONO)
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(entry.group.to_uppercase()),
            );
        }
        let selected = entry.id == current;
        let color = if selected {
            palette.current_ink
        } else {
            palette.secondary_ink
        };
        let tx = sender.clone();
        let id = entry.id;
        let button_id = format!("session-library-rail-page-{id}");
        nav = nav.child(
            gpui_view::action_button_with_body(
                button_id,
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(icons::icon(screen_index::entry_icon(entry), 16., color))
                    .child(entry.label),
                entry.label.into(),
                None,
                Rc::new(move || {
                    let _ = tx.try_send(Action::Office(office::OfficeAction::Navigate(id)));
                }),
            )
            .aria_selected(selected)
            .flex_none()
            .flex()
            .items_center()
            .h(px(36.))
            .px(px(10.))
            .rounded(px(8.))
            .text_size(px(14.))
            .text_color(rgb(color))
            .when(selected, |button| {
                button
                    .bg(rgb(palette.current))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .hover(move |style| style.bg(rgb(palette.hover))),
        );
    }
    if current_group.is_none() {
        nav = nav.child(
            div()
                .px(px(10.))
                .py(px(8.))
                .child(hint("No matching pages.", palette)),
        );
    }
    let open_index = sender.clone();
    let index_button = gpui_view::action_button_with_body(
        "session-library-screen-index".into(),
        div()
            .flex()
            .w_full()
            .items_center()
            .gap(px(10.))
            .child(icons::icon(icons::Icon::Grid, 16., palette.secondary_ink))
            .child(div().flex_1().child("Screen index"))
            .child(
                div()
                    .debug_selector(|| "session-library-screen-index-chevron".into())
                    .child(settings_pages::chevron_right(16., palette.secondary_ink)),
            ),
        "Screen index".into(),
        None,
        Rc::new(move || {
            let _ = open_index.try_send(Action::ScreenIndex(screen_index::Action::OpenIndex));
        }),
    )
    .flex_none()
    .h(px(44.))
    .flex()
    .items_center()
    .px(px(10.))
    .mt(px(8.))
    .border_t_1()
    .border_color(rgb(palette.divider))
    .text_size(px(13.))
    .text_color(rgb(palette.secondary_ink))
    .hover(move |style| style.bg(rgb(palette.hover)));

    let rail = div()
        .scene_probe("session-library-rail")
        .debug_selector(|| "session-library-rail".into())
        .id("session-library-rail")
        .flex()
        .flex_col()
        .flex_none()
        .min_h_0()
        .bg(rgb(palette.chrome))
        .border_color(rgb(palette.divider))
        .pt(px(16.))
        .pb(px(12.))
        .px(px(12.));
    let rail = if narrow {
        rail.w_full().max_h(px(320.)).border_b_1()
    } else {
        rail.w(gpui::relative(0.22))
            .min_w(px(240.))
            .max_w(px(304.))
            .h_full()
            .border_r_1()
    };

    rail.when_some(rail_search, |rail, field| {
        rail.child(
            div()
                .debug_selector(|| "session-library-rail-search".into())
                .flex()
                .flex_none()
                .mb(px(12.))
                .h(px(38.))
                .gap(px(8.))
                .items_center()
                .px(px(10.))
                .rounded(px(9.))
                .border_1()
                .border_color(rgb(palette.divider))
                .bg(rgb(palette.canvas))
                .child(icons::icon(icons::Icon::Search, 15., palette.secondary_ink))
                .child(div().flex_1().min_w_0().child(field))
                .child(
                    div()
                        .debug_selector(|| "session-library-rail-key".into())
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(20.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(rgb(palette.divider))
                        .text_size(px(12.))
                        .text_color(rgb(palette.secondary_ink))
                        .child("/"),
                ),
        )
    })
    .child(nav)
    .child(index_button)
}

struct RowActionSpec {
    id: String,
    text: &'static str,
    accessible_name: String,
    pressed: Option<bool>,
    action: Option<Action>,
}

fn row_action_label(verb: &str, row: &ui::SessionRow) -> String {
    format!("{verb} {}", row.title)
}

fn row_action_specs(
    row: &ui::SessionRow,
    state: &State,
    actionable_revision: Option<u64>,
    pin_mode: bool,
) -> Vec<RowActionSpec> {
    let Some(revision) = actionable_revision else {
        return vec![RowActionSpec {
            id: format!("session-open-{}", row.id),
            text: "Open",
            accessible_name: row_action_label("Open", row),
            pressed: None,
            action: None,
        }];
    };
    if pin_mode {
        return vec![RowActionSpec {
            id: format!("session-pin-{}", row.id),
            text: if row.pinned { "Unpin" } else { "Pin" },
            accessible_name: view::pin_label(row),
            pressed: Some(row.pinned),
            action: Some(Action::Intent(view::pin_intent(revision, row))),
        }];
    }
    let open = RowActionSpec {
        id: format!("session-open-{}", row.id),
        text: "Open",
        accessible_name: row_action_label("Open", row),
        pressed: None,
        action: Some(Action::Intent(Intent::SelectSession {
            revision,
            session_id: row.id.clone(),
        })),
    };
    if row.archived || row.removed {
        let restoring = state.pending_archives.contains(&row.id);
        let restore = RowActionSpec {
            id: format!("session-restore-{}", row.id),
            text: if restoring { "Restoring…" } else { "Restore" },
            accessible_name: row_action_label("Restore", row),
            pressed: None,
            action: (!restoring).then(|| {
                Action::Intent(Intent::ArchiveListed {
                    revision,
                    session_id: row.id.clone(),
                    archived: false,
                })
            }),
        };
        vec![restore, open]
    } else {
        let manage = RowActionSpec {
            id: format!("session-manage-{}", row.id),
            text: "Manage",
            accessible_name: row_action_label("Manage", row),
            pressed: None,
            action: Some(Action::ManageSessionRow {
                revision,
                session_id: row.id.clone(),
            }),
        };
        vec![manage, open]
    }
}

fn render_session_row(
    row: &ui::SessionRow,
    state: &State,
    actionable_revision: Option<u64>,
    pin_mode: bool,
    sender: &Sender<Action>,
    palette: ShellPalette,
) -> impl IntoElement {
    let status = view::session_status(row);
    let context_label = connection_context_label(&state.connection);
    let subtitle = match (row.directory.as_deref(), context_label) {
        (Some(dir), Some(host)) => Some(format!("{} · {host}", view::workspace_base(dir))),
        (Some(dir), None) => Some(view::workspace_base(dir)),
        (None, Some(host)) => Some(host.to_owned()),
        (None, None) => None,
    };
    let row_id = format!("overview-session-{}", row.id);
    let mut actions_group = div().flex().flex_none().items_center().gap_2();
    for spec in row_action_specs(row, state, actionable_revision, pin_mode) {
        let control = if let Some(action) = spec.action {
            let tx = sender.clone();
            secondary(
                gpui_view::action_button(
                    spec.id,
                    spec.text.into(),
                    spec.accessible_name,
                    spec.pressed,
                    Rc::new(move || {
                        let _ = tx.try_send(action.clone());
                    }),
                ),
                palette,
            )
        } else {
            unavailable_control(spec.id, spec.text, &spec.accessible_name, palette)
        };
        actions_group = actions_group.child(control);
    }

    div()
        .scene_probe(&row_id)
        .debug_selector({
            let row_id = row_id.clone();
            move || row_id.clone()
        })
        .id(row_id)
        .w_full()
        .min_h(px(52.))
        .px_3()
        .py_2()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .rounded(px(8.))
        .border_1()
        .border_color(gpui::transparent_black())
        .when(
            state.chat.selected_session.as_deref() == Some(row.id.as_str()),
            |el| {
                el.bg(rgb(palette.current))
                    .border_color(rgb(palette.accent_line))
            },
        )
        .hover(move |style| {
            style
                .bg(rgb(palette.hover))
                .border_color(rgb(palette.subtle))
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .flex_1()
                .min_w_0()
                .child(session_signal(status, palette))
                .child(
                    column()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(14.))
                                        .line_height(px(20.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(palette.ink))
                                        .child(view::safe_text(&row.title)),
                                )
                                .when(row.origin.as_deref() == Some("dots-executor"), |header| {
                                    header.child(gpui_view::dots_origin_badge(&row.id, palette))
                                }),
                        )
                        .when_some(subtitle, |column, subtitle| {
                            column.child(
                                div()
                                    .truncate()
                                    .font_family(MONO)
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(rgb(palette.secondary_ink))
                                    .child(subtitle),
                            )
                        }),
                ),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .when(row.pinned, |tail| {
                    tail.child(
                        div()
                            .debug_selector(|| format!("overview-pinned-{}", row.id))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(22.))
                            .child(icons::icon(icons::Icon::Pin, 16., palette.secondary_ink)),
                    )
                })
                .child(shell::state_label(
                    status,
                    session_status_tone(status),
                    palette,
                ))
                .child(actions_group),
        )
}

pub(super) fn render(inputs: LibraryInputs<'_>) -> Div {
    let LibraryInputs {
        state,
        mut filter,
        pin_mode,
        sender,
        palette,
        search,
        rail_search,
        rail_query,
        draft_directory,
        viewport_width,
    } = inputs;

    let button = |id: String, label: String, pressed: Option<bool>, action: Action| {
        let sender = sender.clone();
        gpui_view::action_button(
            id,
            label.clone(),
            label,
            pressed,
            Rc::new(move || {
                let _ = sender.try_send(action.clone());
            }),
        )
    };
    let icon_control =
        |id: &str, label: &str, glyph: icons::Icon, pressed: Option<bool>, action: Action| {
            let sender = sender.clone();
            gpui_view::action_button_with_body(
                id.into(),
                icons::icon(glyph, 16., palette.ink),
                label.into(),
                pressed,
                Rc::new(move || {
                    let _ = sender.try_send(action.clone());
                }),
            )
            .tooltip(icons::hint(label, palette))
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .size(px(32.))
            .p_0()
            .rounded(px(6.))
            .hover(move |style| crate::gpui_host::shell::raise(style, palette))
        };

    let narrow = viewport_width > 0. && viewport_width < NARROW_BREAKPOINT;
    let show_rail = !narrow || filter.rail_open;
    let mut main = page_column(palette)
        .scene_probe("session-library-main")
        .gap(px(14.));

    let narrow_pages_toggle = narrow.then(|| {
        let tx = sender.clone();
        let next_filter = filter.toggle_rail();
        secondary(
            gpui_view::action_button(
                "session-library-rail-toggle".into(),
                if filter.rail_open {
                    "Hide pages".into()
                } else {
                    "Pages".into()
                },
                "Toggle session tools pages".into(),
                Some(filter.rail_open),
                Rc::new(move || {
                    let _ = tx.try_send(Action::SessionFilter(next_filter));
                }),
            ),
            palette,
        )
    });

    let Some((page, actionable_revision)) =
        view::displayable_at(&state.sessions, &state.connection)
    else {
        main = main
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        column()
                            .gap(px(2.))
                            .child(caps("SESSION TOOLS", palette))
                            .child(page_title("Session library", palette)),
                    )
                    .children(narrow_pages_toggle),
            )
            .child(hint(
                view::unavailable(&state.sessions, "Sessions"),
                palette,
            ));
        return wrap_with_rail(
            narrow,
            show_rail,
            rail_search,
            rail_query,
            sender,
            palette,
            main,
        );
    };

    let mut listed: Vec<&ui::SessionRow> = page
        .items
        .iter()
        .filter(|row| view::session_listed(row))
        .collect();
    listed.sort_by(|a, b| b.activity.cmp(&a.activity).then_with(|| a.id.cmp(&b.id)));

    let current_repo = current_repo_directory(state, draft_directory);
    filter.status = filter.status.min(STATUS_LABELS.len() - 1);
    if current_repo.is_none() {
        filter.current_repo = false;
    }

    let scoped_all: Vec<&ui::SessionRow> = listed
        .iter()
        .copied()
        .filter(|row| {
            !filter.current_repo
                || current_repo.is_none_or(|dir| row.directory.as_deref() == Some(dir))
        })
        .collect();
    let recent_count = scoped_all
        .iter()
        .filter(|row| !row.archived && !row.removed)
        .count();
    let archived_count = scoped_all
        .iter()
        .filter(|row| row.archived && !row.removed)
        .count();
    let removed_count = scoped_all.iter().filter(|row| row.removed).count();

    let view_items: Vec<&ui::SessionRow> = scoped_all
        .iter()
        .copied()
        .filter(|row| match filter.view {
            LibraryView::Recent => !row.archived && !row.removed,
            LibraryView::Archived => row.archived && !row.removed,
            LibraryView::Removed => row.removed,
        })
        .collect();

    let new_chat = if actionable_revision.is_some() {
        primary(
            button(
                "overview-new".into(),
                "New chat".into(),
                None,
                Action::Intent(Intent::NewChat),
            ),
            palette,
        )
    } else {
        unavailable_control("overview-new".into(), "New chat", "New chat", palette)
    };

    main = main.child(
        div()
            .flex()
            .flex_wrap()
            .items_end()
            .justify_between()
            .gap_3()
            .pb_1()
            .child(
                column()
                    .gap(px(2.))
                    .child(caps("SESSION TOOLS", palette))
                    .child(page_title("Session library", palette)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children(narrow_pages_toggle)
                    .child(icon_control(
                        "pin-mode",
                        "Edit pins",
                        icons::Icon::Pin,
                        Some(pin_mode),
                        Action::PinMode,
                    ))
                    .child(secondary(
                        button(
                            "overview-workspaces".into(),
                            "Open Workspaces".into(),
                            None,
                            Action::Intent(Intent::Show(Page::Workspaces)),
                        ),
                        palette,
                    ))
                    .child(new_chat),
            ),
    );

    let mut views = segmented("session-library-views", "Session library view");
    for (id, label, target_view, count) in [
        (
            "session-library-view-recent",
            "Recent",
            LibraryView::Recent,
            recent_count,
        ),
        (
            "session-library-view-archived",
            "Archived",
            LibraryView::Archived,
            archived_count,
        ),
        (
            "session-library-view-removed",
            "Removed",
            LibraryView::Removed,
            removed_count,
        ),
    ] {
        let active = filter.view == target_view;
        let tx = sender.clone();
        let next_filter = filter.with_view(target_view);
        let option = gpui_view::action_button(
            id.into(),
            label.into(),
            format!("{label} ({count})"),
            Some(active),
            Rc::new(move || {
                let _ = tx.try_send(Action::SessionFilter(next_filter));
            }),
        )
        .child(
            div()
                .ml_1()
                .font_family(MONO)
                .text_size(px(11.))
                .text_color(rgb(palette.secondary_ink))
                .child(count.to_string()),
        );
        views = views.child(segment(option, active, palette));
    }

    let scope_control = current_repo.map(|dir| {
        let repo_name = view::workspace_base(dir);
        let label = if filter.current_repo {
            format!("Repo: {repo_name}")
        } else {
            "All workspaces".to_owned()
        };
        let aria = if filter.current_repo {
            format!("Scope: current repository {repo_name}")
        } else {
            format!("Scope: all workspaces (switch to {repo_name})")
        };
        let tx = sender.clone();
        let next_filter = filter.with_current_repo(!filter.current_repo);
        secondary(
            gpui_view::action_button(
                "session-library-scope".into(),
                label,
                aria,
                Some(filter.current_repo),
                Rc::new(move || {
                    let _ = tx.try_send(Action::SessionFilter(next_filter));
                }),
            ),
            palette,
        )
    });

    main = main.child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(views)
                    .children(scope_control),
            )
            .child(caps(
                &format!(
                    "{} loaded · {} pinned",
                    view_items.len(),
                    view_items.iter().filter(|row| row.pinned).count()
                ),
                palette,
            )),
    );

    if let Some(search) = search {
        let find = if actionable_revision.is_some() {
            icon_control(
                "search-sessions",
                "Search Sessions",
                icons::Icon::Search,
                None,
                Action::Search,
            )
        } else {
            gpui_view::disabled_button("search-sessions".into(), "", "Search Sessions".into())
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .size(px(32.))
                .p_0()
                .child(icons::icon(icons::Icon::Search, 16., palette.tertiary_ink))
        };
        main = main.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(field_frame(search, palette).max_w_full()),
                )
                .child(find),
        );
    }

    let mut status_filters = segmented("session-status-filters", "Session status");
    for (index, label) in STATUS_LABELS.into_iter().enumerate() {
        let count = view_items
            .iter()
            .filter(|row| index == 0 || view::session_status(row) == label)
            .count();
        let active = index == filter.status;
        let tx = sender.clone();
        let next_filter = filter.with_status(index);
        let option = gpui_view::action_button(
            format!("session-status-{label}"),
            label.into(),
            format!("{label} ({count})"),
            Some(active),
            Rc::new(move || {
                let _ = tx.try_send(Action::SessionFilter(next_filter));
            }),
        )
        .child(
            div()
                .ml_1()
                .font_family(MONO)
                .text_size(px(11.))
                .text_color(rgb(palette.secondary_ink))
                .child(count.to_string()),
        );
        status_filters = status_filters.child(segment(option, active, palette));
    }
    main = main.child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(status_filters),
    );

    let filtered_rows: Vec<&ui::SessionRow> = view_items
        .into_iter()
        .filter(|row| {
            filter.status == 0 || view::session_status(row) == STATUS_LABELS[filter.status]
        })
        .collect();

    let mut list = column()
        .id("sessions-list")
        .gap(px(4.))
        .rounded(px(8.))
        .p_2()
        .border_1()
        .border_color(rgb(palette.divider))
        .bg(rgb(palette.chrome));

    if filtered_rows.is_empty() {
        let empty_copy = if filter.view == LibraryView::Removed {
            "No removed Sessions."
        } else if filter.view == LibraryView::Archived {
            "No archived Sessions."
        } else if filter.current_repo && !listed.is_empty() {
            "No Sessions in this repository. Switch to All workspaces to view others."
        } else {
            "No Sessions found."
        };
        list = list.child(div().px_3().py_2().child(hint(empty_copy, palette)));
    } else if filter.view == LibraryView::Recent && filter.status == 0 {
        for (key, group_rows) in group_active_rows(&filtered_rows) {
            let group_id = format!(
                "session-library-group-{}",
                key.label().to_lowercase().replace(' ', "-")
            );
            list = list.child(
                div()
                    .scene_probe(&group_id)
                    .debug_selector({
                        let group_id = group_id.clone();
                        move || group_id.clone()
                    })
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .child(caps(
                        &format!("{} · {}", key.label().to_uppercase(), group_rows.len()),
                        palette,
                    )),
            );
            for row in group_rows {
                list = list.child(render_session_row(
                    row,
                    state,
                    actionable_revision,
                    pin_mode,
                    sender,
                    palette,
                ));
            }
        }
    } else {
        for row in filtered_rows {
            list = list.child(render_session_row(
                row,
                state,
                actionable_revision,
                pin_mode,
                sender,
                palette,
            ));
        }
    }
    main = main.child(list);

    if let Some(cursor) = &page.next {
        main = main.child(
            div()
                .flex()
                .child(if let Some(revision) = actionable_revision {
                    secondary(
                        button(
                            "overview-more".into(),
                            "Load more Sessions".into(),
                            None,
                            Action::Intent(Intent::MoreSessions {
                                revision,
                                cursor: cursor.clone(),
                            }),
                        ),
                        palette,
                    )
                } else {
                    unavailable_control(
                        "overview-more".into(),
                        "Load more Sessions",
                        "Load more Sessions",
                        palette,
                    )
                }),
        );
    }

    wrap_with_rail(
        narrow,
        show_rail,
        rail_search,
        rail_query,
        sender,
        palette,
        main,
    )
}

fn wrap_with_rail(
    narrow: bool,
    show_rail: bool,
    rail_search: Option<AnyElement>,
    rail_query: &str,
    sender: &Sender<Action>,
    palette: ShellPalette,
    main: impl IntoElement,
) -> Div {
    let mut shell = div().flex().size_full().min_h_0();
    shell = if narrow {
        shell.flex_col()
    } else {
        shell.flex_row()
    };
    if show_rail {
        shell = shell.child(render_tools_rail(
            rail_search,
            rail_query,
            narrow,
            (SESSION_LIBRARY_SCREEN_ID, None),
            sender,
            palette,
        ));
    }
    shell.child(
        div()
            .id("sessions-overview")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .child(main),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        id: &str,
        directory: Option<&str>,
        archived: bool,
        running: bool,
        pinned: bool,
    ) -> ui::SessionRow {
        ui::SessionRow {
            id: id.into(),
            title: id.into(),
            directory: directory.map(str::to_owned),
            parent_id: None,
            origin: None,
            activity: 10,
            archived,
            removed: false,
            pinned,
            ordinary: true,
            status_known: true,
            running,
            waiting: false,
        }
    }

    #[test]
    fn library_filter_default_and_typed_transitions_clamp_status() {
        let base = LibraryFilter::default();
        assert_eq!(base.status, 0);
        assert_eq!(base.view, LibraryView::Recent);
        assert!(!base.current_repo);
        assert!(!base.rail_open);

        let next = base
            .with_status(99)
            .with_view(LibraryView::Removed)
            .with_current_repo(true)
            .toggle_rail();
        assert_eq!(next.status, STATUS_LABELS.len() - 1);
        assert_eq!(next.view, LibraryView::Removed);
        assert!(next.current_repo);
        assert!(next.rail_open);
        assert!(!next.toggle_rail().rail_open);
    }

    #[test]
    fn archived_rows_reach_session_listed_and_identity_grouping_keeps_duplicate_directories_distinct()
     {
        let a = row("ses_a", Some("/work/alpha"), false, true, false);
        let b = row("ses_b", Some("/work/alpha"), false, false, true);
        let c = row("ses_c", Some("/work/alpha"), true, false, false);
        assert!(view::session_listed(&a));
        assert!(view::session_listed(&b));
        assert!(view::session_listed(&c));

        let active = vec![&a, &b];
        let grouped = group_active_rows(&active);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[0].0, view::RailKey::Running);
        assert_eq!(grouped[0].1[0].id, "ses_a");
        assert_eq!(grouped[1].0, view::RailKey::Pinned);
        assert_eq!(grouped[1].1[0].id, "ses_b");
    }

    #[test]
    fn the_rail_on_a_coordination_page_lists_that_page_under_its_own_group() {
        let pages = rail_pages("", 81);
        assert!(pages.iter().any(|entry| entry.id == 81));
        assert!(pages.iter().any(|entry| entry.group == "Session tools"));
        assert!(
            rail_pages("", SESSION_LIBRARY_SCREEN_ID)
                .iter()
                .all(|entry| entry.id != 81)
        );
    }

    #[test]
    fn rail_pages_defaults_to_access_and_session_tools_and_filters_globally_on_query() {
        let default_pages = rail_pages("", SESSION_LIBRARY_SCREEN_ID);
        assert!(default_pages.iter().any(|entry| entry.id == 71));
        assert!(default_pages.iter().any(|entry| entry.id == 73));
        assert!(default_pages.iter().any(|entry| entry.id == 69));
        assert!(
            default_pages
                .iter()
                .all(|entry| matches!(entry.group, "Access & navigation" | "Session tools"))
        );

        let filtered = rail_pages("usage overview", SESSION_LIBRARY_SCREEN_ID);
        assert!(filtered.iter().any(|entry| entry.id == 117));
        assert!(rail_pages("zzz-nonexistent-page", SESSION_LIBRARY_SCREEN_ID).is_empty());
    }

    #[test]
    fn a_coordination_rail_shows_a_different_icon_for_each_entry_except_where_v3_repeats_one() {
        let shown = rail_pages("", 81);
        for (position, left) in shown.iter().enumerate() {
            let icon = screen_index::entry_icon(left);
            assert_ne!(
                icon,
                icons::Icon::Chat,
                "{} shows the chat icon",
                left.label
            );
            for right in &shown[position + 1..] {
                assert!(
                    icon != screen_index::entry_icon(right)
                        || matches!((left.id, right.id), (64, 87) | (68, 70)),
                    "{} and {} share an icon",
                    left.label,
                    right.label
                );
            }
        }
    }

    #[gpui::test]
    fn a_coordination_rail_opened_on_workspaces_can_be_read_and_pressed(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Rail {
            sender: Sender<Action>,
            open: bool,
        }

        impl Render for Rail {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().size_full().flex().children(
                    self.open
                        .then(|| {
                            coordination_rail(
                                div().into_any_element(),
                                "",
                                81,
                                &self.sender,
                                presentation::shell_palette("dark", true),
                                window,
                                cx,
                            )
                        })
                        .flatten(),
                )
            }
        }

        let (sender, actions) = async_channel::unbounded();
        let (rail, cx) = cx.add_window_view(move |_, _| Rail {
            sender,
            open: false,
        });
        cx.simulate_resize(gpui::size(px(1280.), px(560.)));
        rail.update(cx, |rail, cx| {
            rail.open = true;
            cx.notify();
        });
        cx.run_until_parked();

        let search = cx.debug_bounds("session-library-rail-search").unwrap();
        let key = cx.debug_bounds("session-library-rail-key").unwrap();
        assert!(
            search.contains(&key.center()),
            "the / key sits in the search box"
        );
        let list = cx.debug_bounds("session-library-navigation").unwrap();
        assert!(list.top() - search.bottom() >= px(12.));
        for id in 64..=87 {
            let selector = format!("session-library-rail-page-{id}").leak();
            if let Some(entry) = cx.debug_bounds(selector) {
                assert!(
                    entry.top() >= list.top() || entry.bottom() <= list.top(),
                    "entry {id} is cut in half under the search box"
                );
            }
        }

        let workspaces = cx.debug_bounds("session-library-rail-page-81").unwrap();
        assert!(workspaces.top() >= list.top() && workspaces.bottom() <= list.bottom());
        cx.simulate_click(workspaces.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Office(office::OfficeAction::Navigate(81)))
        ));
        let chevron = cx
            .debug_bounds("session-library-screen-index-chevron")
            .unwrap();
        cx.simulate_click(chevron.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::ScreenIndex(screen_index::Action::OpenIndex))
        ));
    }

    #[test]
    fn row_action_specs_set_exact_accessible_names_preserve_pin_labels_and_bind_to_stable_id() {
        let mut state = State::default();
        let mut active_a = row("ses_stable_1", Some("/work/alpha"), false, false, false);
        active_a.title = "Release planning".into();
        let mut active_b = row("ses_stable_2", Some("/work/alpha"), false, false, true);
        active_b.title = "Release planning".into();

        let specs_a = row_action_specs(&active_a, &state, Some(42), false);
        assert_eq!(specs_a.len(), 2);
        assert_eq!(specs_a[0].id, "session-manage-ses_stable_1");
        assert_eq!(specs_a[0].text, "Manage");
        assert_eq!(specs_a[0].accessible_name, "Manage Release planning");
        assert!(matches!(
            &specs_a[0].action,
            Some(Action::ManageSessionRow {
                revision: 42,
                session_id,
            }) if session_id == "ses_stable_1"
        ));
        assert_eq!(specs_a[1].id, "session-open-ses_stable_1");
        assert_eq!(specs_a[1].text, "Open");
        assert_eq!(specs_a[1].accessible_name, "Open Release planning");
        assert!(matches!(
            &specs_a[1].action,
            Some(Action::Intent(Intent::SelectSession {
                revision: 42,
                session_id,
            })) if session_id == "ses_stable_1"
        ));

        let specs_b = row_action_specs(&active_b, &state, Some(42), false);
        assert_eq!(specs_b[0].id, "session-manage-ses_stable_2");
        assert_eq!(specs_b[0].accessible_name, "Manage Release planning");
        assert!(matches!(
            &specs_b[0].action,
            Some(Action::ManageSessionRow {
                revision: 42,
                session_id,
            }) if session_id == "ses_stable_2"
        ));

        let pin_a = row_action_specs(&active_a, &state, Some(42), true);
        assert_eq!(pin_a.len(), 1);
        assert_eq!(pin_a[0].text, "Pin");
        assert_eq!(pin_a[0].accessible_name, view::pin_label(&active_a));
        assert_eq!(pin_a[0].pressed, Some(false));
        assert!(matches!(
            &pin_a[0].action,
            Some(Action::Intent(Intent::Pin {
                revision: 42,
                session_id,
                pinned: true,
            })) if session_id == "ses_stable_1"
        ));

        let pin_b = row_action_specs(&active_b, &state, Some(42), true);
        assert_eq!(pin_b[0].text, "Unpin");
        assert_eq!(pin_b[0].accessible_name, view::pin_label(&active_b));
        assert_eq!(pin_b[0].pressed, Some(true));

        let mut archived = row("ses_arch_9", Some("/work/alpha"), true, false, false);
        archived.title = "Archived rollout".into();
        let archived_specs = row_action_specs(&archived, &state, Some(42), false);
        assert_eq!(archived_specs.len(), 2);
        assert_eq!(archived_specs[0].id, "session-restore-ses_arch_9");
        assert_eq!(archived_specs[0].text, "Restore");
        assert_eq!(
            archived_specs[0].accessible_name,
            "Restore Archived rollout"
        );
        assert!(matches!(
            &archived_specs[0].action,
            Some(Action::Intent(Intent::ArchiveListed {
                revision: 42,
                session_id,
                archived: false,
            })) if session_id == "ses_arch_9"
        ));
        assert_eq!(archived_specs[1].id, "session-open-ses_arch_9");
        assert_eq!(archived_specs[1].text, "Open");
        assert_eq!(archived_specs[1].accessible_name, "Open Archived rollout");

        state.pending_archives.insert("ses_arch_9".into());
        let restoring_specs = row_action_specs(&archived, &state, Some(42), false);
        assert_eq!(restoring_specs[0].text, "Restoring…");
        assert_eq!(
            restoring_specs[0].accessible_name,
            "Restore Archived rollout"
        );
        assert!(restoring_specs[0].action.is_none());

        let disconnected = row_action_specs(&active_a, &state, None, false);
        assert_eq!(disconnected.len(), 1);
        assert_eq!(disconnected[0].text, "Open");
        assert_eq!(disconnected[0].accessible_name, "Open Release planning");
        assert!(disconnected[0].action.is_none());

        let mut removed = row("ses_rem_5", Some("/work/alpha"), true, false, false);
        removed.removed = true;
        removed.title = "Removed rollout".into();
        let removed_specs = row_action_specs(&removed, &state, Some(42), false);
        assert_eq!(removed_specs.len(), 2);
        assert_eq!(removed_specs[0].id, "session-restore-ses_rem_5");
        assert_eq!(removed_specs[0].text, "Restore");
        assert_eq!(removed_specs[0].accessible_name, "Restore Removed rollout");
        assert!(matches!(
            &removed_specs[0].action,
            Some(Action::Intent(Intent::ArchiveListed {
                revision: 42,
                session_id,
                archived: false,
            })) if session_id == "ses_rem_5"
        ));
        assert_eq!(removed_specs[1].id, "session-open-ses_rem_5");
        assert_eq!(removed_specs[1].text, "Open");
        assert_eq!(removed_specs[1].accessible_name, "Open Removed rollout");
    }
}
