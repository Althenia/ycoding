use super::*;

pub(super) struct SessionSummary<'a> {
    pub title: &'a str,
    pub id: &'a str,
    pub directory: Option<&'a str>,
    pub archived: bool,
    pub removed: bool,
    pub pinned: bool,
    pub status_known: bool,
    pub running: bool,
    pub waiting: bool,
    pub has_revert: bool,
}

pub(super) fn record_for<'a>(
    session: Option<&'a ui::SessionRow>,
    target: &str,
) -> Option<&'a ui::SessionRow> {
    session.filter(|row| row.id == target)
}

pub(super) fn title_fill(
    record: Option<&ui::SessionRow>,
    shown: &str,
    filled: &str,
    typed: bool,
) -> Option<String> {
    record
        .filter(|row| !typed && (shown.is_empty() || shown == filled) && row.title != shown)
        .map(|row| row.title.clone())
}

fn title_heading(title: &str, palette: ShellPalette) -> gpui::Stateful<Div> {
    let title = view::safe_text(title);
    div()
        .id("manage-session-title")
        .role(Role::Heading)
        .aria_label(title.clone())
        .text_size(px(16.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(palette.ink))
        .child(title)
}

pub(super) fn rename_validation(current: &str, proposed: &str) -> Result<String, &'static str> {
    let trimmed = proposed.trim();
    if trimmed.is_empty() {
        return Err("Enter a Session title.");
    }
    if trimmed.chars().any(char::is_control) {
        return Err("Session title cannot contain control characters.");
    }
    if trimmed.encode_utf16().count() > 200 {
        return Err("Session title must be at most 200 characters.");
    }
    if trimmed == current.trim() {
        return Err("Enter a different title to save changes.");
    }
    Ok(trimmed.to_owned())
}

pub(super) fn move_targets(
    directories: &[ui::Directory],
    current: Option<&str>,
) -> Vec<ui::Directory> {
    let current = current.map(str::trim).filter(|value| !value.is_empty());
    let mut seen = Vec::<&str>::new();
    let mut result = Vec::new();
    for dir in directories {
        let path = dir.path.trim();
        if path.is_empty() || current == Some(path) || seen.contains(&path) {
            continue;
        }
        seen.push(path);
        result.push(dir.clone());
    }
    result
}

pub(super) fn archive_action(archived: bool, removed: bool) -> (ui::SessionManage, &'static str) {
    if archived || removed {
        (ui::SessionManage::Unarchive, "Restore")
    } else {
        (ui::SessionManage::Archive, "Archive")
    }
}

pub(super) fn status_label(summary: &SessionSummary<'_>) -> (&'static str, &'static str) {
    if summary.removed {
        ("Removed", "warning")
    } else if summary.archived {
        ("Archived", "warning")
    } else if !summary.status_known {
        ("Status unknown", "muted")
    } else if summary.waiting {
        ("Waiting", "warning")
    } else if summary.running {
        ("Running", "accent")
    } else {
        ("Idle", "success")
    }
}

pub(super) fn can_compact(summary: &SessionSummary<'_>, can_write: bool) -> bool {
    can_write && summary.status_known && !summary.running && !summary.has_revert
}

pub(super) fn can_undo(summary: &SessionSummary<'_>, can_write: bool) -> bool {
    can_write && summary.status_known && !summary.running
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render(
    session: Option<&ui::SessionRow>,
    directories: &[ui::Directory],
    proposed_title: &str,
    selected_move: Option<&str>,
    has_revert: bool,
    can_write: bool,
    has_input: bool,
    buttons: &ToolControls,
) -> AnyElement {
    let palette = buttons.palette;
    let Some(row) = session else {
        return card(palette)
            .child(
                div()
                    .text_size(px(14.))
                    .text_color(rgb(palette.ink))
                    .child("No active Session selected."),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_ink))
                    .child("Open a Session from the library to rename, fork, move, archive, restore, or remove it."),
            )
            .child(buttons.action_id(
                "manage-open-library".into(),
                "Open Session library",
                true,
                Event::OpenSessionsLibrary,
            ))
            .into_any_element();
    };

    let summary = SessionSummary {
        title: if row.title.trim().is_empty() {
            &row.id
        } else {
            &row.title
        },
        id: &row.id,
        directory: row.directory.as_deref(),
        archived: row.archived,
        removed: row.removed,
        pinned: row.pinned,
        status_known: row.status_known,
        running: row.running,
        waiting: row.waiting,
        has_revert,
    };
    let (status_text, tone_key) = status_label(&summary);
    let tone = match tone_key {
        "warning" => palette.warning_ink,
        "accent" => palette.current_ink,
        "success" => palette.success_ink,
        _ => palette.secondary_ink,
    };
    let rename_valid = has_input && rename_validation(&row.title, proposed_title).is_ok();
    let targets = move_targets(directories, summary.directory);
    let valid_move = selected_move
        .filter(|path| targets.iter().any(|dir| dir.path == *path))
        .map(str::to_owned);
    let (archive_change, archive_label) = archive_action(summary.archived, summary.removed);
    let compact_enabled = can_compact(&summary, can_write);
    let undo_enabled = can_undo(&summary, can_write);

    let mut header_meta = div().flex().flex_wrap().items_center().gap_2();
    header_meta = header_meta.child(status_badge(status_text, tone, palette));
    if summary.pinned {
        header_meta = header_meta.child(status_badge("Pinned", palette.current_ink, palette));
    }
    if summary.has_revert {
        header_meta =
            header_meta.child(status_badge("Revert staged", palette.warning_ink, palette));
    }

    let identity = card(palette)
        .id("manage-session-identity")
        .debug_selector(|| "manage-session-identity".into())
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(title_heading(summary.title, palette))
                .child(header_meta),
        )
        .child(
            shell::mono()
                .text_size(px(11.5))
                .text_color(rgb(palette.tertiary_ink))
                .child(view::safe_text(summary.id)),
        )
        .when_some(summary.directory, |card, dir| {
            card.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(panels::caps("Directory", palette))
                    .child(
                        shell::mono()
                            .text_size(px(12.))
                            .text_color(rgb(palette.secondary_ink))
                            .child(view::safe_text(dir)),
                    ),
            )
        });

    let rename_card = card(palette)
        .id("manage-session-rename")
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(palette.secondary_ink))
                        .child("Save changes updates this Session's title without restarting running tasks."),
                )
                .child(buttons.primary_action_id(
                    "manage-save-title".into(),
                    "Save changes",
                    can_write && rename_valid,
                    Event::SaveTitle,
                )),
        );

    let mut move_card = card(palette)
        .id("manage-session-move")
        .child(panels::caps("Move to workspace", palette));
    if targets.is_empty() {
        move_card = move_card.child(
            div()
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child(
                    "No other registered working directories are available for this connection.",
                ),
        );
    } else {
        let mut target_list = div()
            .id("manage-move-targets")
            .role(Role::RadioGroup)
            .aria_label("Target workspace folder")
            .flex()
            .flex_col()
            .gap_1();
        for dir in &targets {
            let active = valid_move.as_deref() == Some(dir.path.as_str());
            let label = format!(
                "{} · {}",
                view::safe_text(&dir.name),
                view::safe_text(&dir.path)
            );
            target_list = target_list.child(buttons.choice_id(
                format!("manage-move-{}", dir.path),
                &label,
                active,
                can_write,
                Event::SelectMoveDir(dir.path.clone()),
            ));
        }
        move_card = move_card
            .child(target_list)
            .child(div().flex().justify_end().child(buttons.action_id(
                "manage-move-submit".into(),
                "Move session",
                can_write && valid_move.is_some(),
                Event::MoveSession,
            )));
    }

    let mut lifecycle = card(palette)
        .id("manage-session-lifecycle")
        .child(panels::caps("Lifecycle & recovery", palette))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(buttons.action_id(
                    "manage-fork".into(),
                    "Fork",
                    can_write,
                    Event::Manage(ui::SessionManage::Fork),
                ))
                .child(buttons.action_id(
                    "manage-archive".into(),
                    archive_label,
                    can_write,
                    Event::Manage(archive_change),
                ))
                .when(!summary.removed, |row| {
                    row.child(buttons.action_id(
                        "manage-remove".into(),
                        "Remove",
                        can_write,
                        Event::Manage(ui::SessionManage::RemoveFromWorkspace),
                    ))
                })
                .child(buttons.action_id(
                    "manage-compact".into(),
                    "Compact",
                    compact_enabled,
                    Event::Manage(ui::SessionManage::Compact),
                ))
                .when(!summary.has_revert, |row| {
                    row.child(buttons.action_id(
                        "manage-undo".into(),
                        "Undo last turn",
                        undo_enabled,
                        Event::Tab(Tab::Undo),
                    ))
                })
                .when(summary.has_revert, |row| {
                    row.child(buttons.action_id(
                        "manage-redo".into(),
                        "Restore reverted turns",
                        undo_enabled,
                        Event::Manage(ui::SessionManage::Redo),
                    ))
                })
                .child(buttons.danger_action_id(
                    "manage-delete".into(),
                    "Delete permanently",
                    can_write,
                    Event::Manage(ui::SessionManage::Delete),
                )),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(rgb(palette.tertiary_ink))
                .child("Archive or remove hides this Session reversibly (Restore brings it back). Delete permanently removes Session history and cannot be undone; repository files stay untouched."),
        );
    if summary.has_revert {
        lifecycle = lifecycle.child(
            div()
                .text_size(px(12.))
                .text_color(rgb(palette.warning_ink))
                .child("A revert is staged. Restore it here or commit it from Editor context."),
        );
    }

    let links = div()
        .flex()
        .flex_wrap()
        .gap_2()
        .child(buttons.action_id(
            "manage-link-library".into(),
            "Session library",
            true,
            Event::OpenSessionsLibrary,
        ))
        .child(buttons.action_id(
            "manage-link-conversation".into(),
            "Open conversation",
            true,
            Event::Close,
        ));

    column()
        .gap_3()
        .child(identity)
        .child(rename_card)
        .child(move_card)
        .child(lifecycle)
        .child(links)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(archived: bool, running: bool, status_known: bool) -> ui::SessionRow {
        ui::SessionRow {
            id: "ses_1".into(),
            title: "Release planning".into(),
            directory: Some("/repo/ycoding".into()),
            parent_id: None,
            origin: None,
            activity: 100,
            archived,
            removed: false,
            pinned: true,
            ordinary: true,
            status_known,
            running,
            waiting: false,
        }
    }

    #[test]
    fn an_untouched_empty_title_field_is_filled_and_typed_text_is_kept() {
        let record = row(false, false, true);
        assert_eq!(
            title_fill(Some(&record), "", "Release planning", false),
            Some("Release planning".to_owned())
        );
        assert_eq!(
            title_fill(Some(&record), "", "Release planning", true),
            None
        );
        assert_eq!(
            title_fill(Some(&record), "Mine", "Release planning", false),
            None
        );
    }

    #[test]
    fn rename_validation_trims_and_rejects_empty_unchanged_and_control() {
        assert_eq!(
            rename_validation("Release planning", "  Mac beta  "),
            Ok("Mac beta".to_owned())
        );
        assert!(rename_validation("Release planning", "   ").is_err());
        assert!(rename_validation("Release planning", "Release planning").is_err());
        assert!(rename_validation("Release planning", "Bad\nTitle").is_err());
        assert!(rename_validation("Release planning", &"a".repeat(201)).is_err());
    }

    #[test]
    fn move_targets_exclude_current_directory_and_deduplicate() {
        let dirs = vec![
            ui::Directory {
                path: "/repo/ycoding".into(),
                name: "ycoding".into(),
            },
            ui::Directory {
                path: "/repo/lab".into(),
                name: "lab".into(),
            },
            ui::Directory {
                path: "/repo/lab".into(),
                name: "lab duplicate".into(),
            },
            ui::Directory {
                path: "   ".into(),
                name: "blank".into(),
            },
        ];
        let targets = move_targets(&dirs, Some("/repo/ycoding"));
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].path, "/repo/lab");
    }

    #[test]
    fn archive_and_restore_match_current_archived_state() {
        assert_eq!(
            archive_action(false, false),
            (ui::SessionManage::Archive, "Archive")
        );
        assert_eq!(
            archive_action(true, false),
            (ui::SessionManage::Unarchive, "Restore")
        );
        assert_eq!(
            archive_action(true, true),
            (ui::SessionManage::Unarchive, "Restore")
        );
        let idle = SessionSummary {
            title: "t",
            id: "s",
            directory: None,
            archived: false,
            removed: false,
            pinned: false,
            status_known: true,
            running: false,
            waiting: false,
            has_revert: false,
        };
        assert_eq!(status_label(&idle), ("Idle", "success"));
        let removed = SessionSummary {
            archived: true,
            removed: true,
            ..idle
        };
        assert_eq!(status_label(&removed), ("Removed", "warning"));
        assert!(can_compact(&idle, true));
        assert!(can_undo(&idle, true));
        let reverted = SessionSummary {
            has_revert: true,
            ..idle
        };
        assert!(!can_compact(&reverted, true));
        assert!(can_undo(&reverted, true));
    }

    #[gpui::test]
    fn manage_panel_emits_distinct_actions_for_real_session(cx: &mut gpui::TestAppContext) {
        let (tx, rx) = async_channel::unbounded::<Event>();
        struct View {
            row: ui::SessionRow,
            dirs: Vec<ui::Directory>,
            tx: async_channel::Sender<Event>,
        }
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let tx = self.tx.clone();
                render(
                    Some(&self.row),
                    &self.dirs,
                    "Updated title",
                    Some("/repo/lab"),
                    false,
                    true,
                    true,
                    &ToolControls {
                        palette: presentation::shell_palette("dark", true),
                        emit: Rc::new(move |event| {
                            let _ = tx.try_send(event);
                        }),
                    },
                )
            }
        }
        let (_, cx) = cx.add_window_view(move |_, _| View {
            row: row(false, false, true),
            dirs: vec![ui::Directory {
                path: "/repo/lab".into(),
                name: "lab".into(),
            }],
            tx,
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("manage-session-identity").is_some());
        assert!(cx.debug_bounds("manage-save-title").is_some());
        assert!(cx.debug_bounds("manage-move-submit").is_some());
        assert!(cx.debug_bounds("manage-fork").is_some());
        assert!(cx.debug_bounds("manage-archive").is_some());
        let remove_bounds = cx.debug_bounds("manage-remove").unwrap();
        let delete_bounds = cx.debug_bounds("manage-delete").unwrap();
        assert!(cx.debug_bounds("manage-link-library").is_some());
        assert!(cx.debug_bounds("manage-link-conversation").is_some());

        cx.simulate_click(remove_bounds.center(), Default::default());
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Manage(ui::SessionManage::RemoveFromWorkspace))
        ));

        cx.simulate_click(delete_bounds.center(), Default::default());
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Manage(ui::SessionManage::Delete))
        ));
    }
}

#[cfg(test)]
mod title_tests {
    use super::*;

    fn record(id: &str, title: &str) -> ui::SessionRow {
        ui::SessionRow {
            id: id.into(),
            title: title.into(),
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
        }
    }

    #[test]
    fn a_record_that_arrives_after_opening_fills_the_empty_title() {
        let loading = record("ses_b", "");
        assert_eq!(title_fill(Some(&loading), "", "", false), None);
        let loaded = record("ses_b", "Beta");
        assert_eq!(
            title_fill(record_for(Some(&loaded), "ses_b"), "", "", false),
            Some("Beta".into())
        );
        assert!(rename_validation(&loaded.title, "Beta two").is_ok());
    }

    #[test]
    fn a_typed_title_is_never_replaced_by_the_arriving_record() {
        let loaded = record("ses_b", "Beta");
        assert_eq!(title_fill(Some(&loaded), "Mine", "", false), None);
        assert_eq!(title_fill(Some(&loaded), "", "", true), None);
    }

    #[test]
    fn another_sessions_record_never_fills_the_page_while_switching() {
        let previous = record("ses_a", "Alpha");
        assert_eq!(record_for(Some(&previous), "ses_b"), None);
        assert_eq!(
            title_fill(record_for(Some(&previous), "ses_b"), "", "", false),
            None
        );
    }

    #[test]
    fn the_manage_page_title_is_exposed_as_a_heading() {
        let palette = crate::presentation::shell_palette("dark", true);
        assert_eq!(
            title_heading("Beta", palette).into_element().a11y_role(),
            Some(Role::Heading)
        );
    }
}
