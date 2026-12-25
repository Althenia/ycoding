use std::{cell::RefCell, rc::Rc, sync::Arc};

use gpui::{
    AnyElement, App, Div, ImageFormat, ObjectFit, Role, ScrollHandle, Stateful, div, img,
    prelude::*, px, rgb,
};

use crate::gpui_view::action_button_with_context;
use crate::{
    artifact::{
        ArtifactError, Command, FileBody, FilePreview, PositionBook, SaveState, SelectedFileState,
        ViewerContent, ViewerState, position_scope,
    },
    presentation::ShellPalette,
    ui::{self, Intent},
};

const FILTER_KINDS: [(&str, &str); 6] = [
    ("", "All"),
    ("video", "Videos"),
    ("trace", "Traces"),
    ("image", "Images"),
    ("report", "Reports"),
    ("file", "Files"),
];

pub(crate) fn image_format(mime: &str) -> Option<ImageFormat> {
    match mime {
        "image/png" => Some(ImageFormat::Png),
        "image/jpeg" => Some(ImageFormat::Jpeg),
        "image/gif" => Some(ImageFormat::Gif),
        "image/webp" => Some(ImageFormat::Webp),
        _ => None,
    }
}

fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024. * 1024.))
    } else {
        format!("{:.2} GiB", bytes as f64 / (1024. * 1024. * 1024.))
    }
}

fn content_kind_label(preview: &FilePreview) -> &'static str {
    match &preview.body {
        FileBody::Image { .. } => "Image",
        FileBody::Text { .. } => {
            let lower = preview.mime.to_ascii_lowercase();
            if lower == "text/html" || lower == "application/xhtml+xml" {
                "Web / report"
            } else {
                "Text"
            }
        }
        FileBody::Metadata { .. } => {
            let lower = preview.mime.to_ascii_lowercase();
            if lower.starts_with("audio/") {
                "Audio"
            } else if lower.starts_with("video/") {
                "Video"
            } else if lower == "text/html" || lower == "application/xhtml+xml" {
                "Web / report"
            } else {
                "Metadata only"
            }
        }
    }
}

pub(crate) fn artifact_drawer_view(
    state: &ui::State,
    submit: Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Option<AnyElement> {
    let drawer = state.chat.artifact.as_ref()?;
    if state.connection.revision() != Some(drawer.revision)
        || state.chat.selected_session.as_ref() != Some(&drawer.session_id)
    {
        return None;
    }
    Some(render_drawer(drawer, submit, palette))
}

fn header_button(
    id: &str,
    label: &'static str,
    palette: ShellPalette,
    activate: Rc<dyn Fn(&mut App)>,
) -> Stateful<Div> {
    action_button_with_context(id.into(), label, label.into(), None, activate)
        .border_1()
        .border_color(rgb(palette.subtle))
        .text_xs()
        .text_color(rgb(palette.ink))
        .hover(|s| s.bg(rgb(palette.hover)))
}

fn render_drawer(
    drawer: &ViewerState,
    submit: Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> AnyElement {
    let title = drawer.title.clone();
    let target_display = drawer.display_target().to_owned();
    let revision = drawer.revision;
    let session_id = drawer.session_id.clone();

    let (can_step_back, report_entry) = match &drawer.content {
        ViewerContent::Folder {
            subpath,
            report_entry,
            selected,
            ..
        } => (
            selected.is_some() || !subpath.is_empty(),
            if selected.is_none() {
                report_entry.clone()
            } else {
                None
            },
        ),
        _ => (false, None),
    };

    let mut header_actions = div().flex().items_center().gap_2();
    if can_step_back {
        let submit = submit.clone();
        header_actions = header_actions.child(header_button(
            "artifact-drawer-back",
            "Back",
            palette,
            Rc::new(move |_| submit(Intent::Artifact(Command::StepBack))),
        ));
    }

    if let Some(report_entry) = report_entry {
        let submit = submit.clone();
        let session_id = session_id.clone();
        header_actions = header_actions.child(header_button(
            "artifact-drawer-open-report",
            "Open report",
            palette,
            Rc::new(move |_| {
                submit(Intent::Artifact(Command::OpenReport {
                    revision,
                    session_id: session_id.clone(),
                    report_entry: report_entry.clone(),
                }))
            }),
        ));
    }

    if let Some(source) = drawer.media_source() {
        let submit = submit.clone();
        header_actions = header_actions.child(header_button(
            "artifact-drawer-play",
            "Play",
            palette,
            Rc::new(move |_| submit(Intent::Artifact(Command::Play(source.clone())))),
        ));
    }
    if let Some(target) = drawer.active_save_target() {
        let saving = matches!(drawer.save, Some(SaveState::Saving { .. }));
        let button = if saving {
            div()
                .id("artifact-drawer-save-original")
                .debug_selector(|| "artifact-drawer-save-original".into())
                .px_2()
                .py_1()
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(palette.subtle))
                .text_xs()
                .text_color(rgb(palette.secondary_ink))
                .child("Saving…")
        } else {
            let submit = submit.clone();
            let session_id = session_id.clone();
            header_button(
                "artifact-drawer-save-original",
                "Save original",
                palette,
                Rc::new(move |_| {
                    submit(Intent::Artifact(Command::PromptSaveOriginal {
                        revision,
                        session_id: session_id.clone(),
                        target: target.clone(),
                    }))
                }),
            )
        };
        header_actions = header_actions.child(button);
    }

    {
        let expanded = drawer_expanded(&session_id, revision);
        let toggle_session = session_id.clone();
        header_actions = header_actions.child(header_button(
            "artifact-drawer-expand",
            if expanded { "Collapse" } else { "Expand" },
            palette,
            Rc::new(move |cx| {
                toggle_drawer_expanded(&toggle_session, revision);
                cx.refresh_windows();
            }),
        ));
    }

    {
        let submit = submit.clone();
        let close_session = session_id.clone();
        header_actions = header_actions.child(header_button(
            "artifact-drawer-close",
            "Close",
            palette,
            Rc::new(move |_| {
                clear_drawer_expanded(&close_session, revision);
                submit(Intent::Artifact(Command::Close));
            }),
        ));
    }

    let body: AnyElement = match &drawer.content {
        ViewerContent::Loading => div()
            .p_4()
            .text_sm()
            .text_color(rgb(palette.secondary_ink))
            .child("Loading artifact…")
            .into_any_element(),
        ViewerContent::Error(error) => render_error_card(error, palette),
        ViewerContent::File(preview) => render_file_preview(drawer, preview, palette),
        ViewerContent::Folder {
            subpath,
            entries,
            total_count,
            next_cursor,
            kind_filter,
            query,
            loading_more,
            selected,
            ..
        } => match selected {
            Some(SelectedFileState::Loading { entry }) => div()
                .id("artifact-file-loading")
                .p_4()
                .text_sm()
                .text_color(rgb(palette.secondary_ink))
                .child(format!("Loading {}…", entry.name))
                .into_any_element(),
            Some(SelectedFileState::Error { error, .. }) => render_error_card(error, palette),
            Some(SelectedFileState::Ready(preview)) => {
                render_file_preview(drawer, preview, palette)
            }
            None => {
                let mut filters = div().flex().flex_wrap().gap_1();
                for (kind_key, label) in FILTER_KINDS {
                    let active = kind_filter == kind_key;
                    let submit = submit.clone();
                    let session_id = session_id.clone();
                    let subpath = subpath.clone();
                    let query = query.clone();
                    let owned_kind = kind_key.to_owned();
                    let pill_id = if kind_key.is_empty() {
                        "artifact-filter-all"
                    } else {
                        match kind_key {
                            "video" => "artifact-filter-video",
                            "trace" => "artifact-filter-trace",
                            "image" => "artifact-filter-image",
                            "report" => "artifact-filter-report",
                            _ => "artifact-filter-file",
                        }
                    };
                    filters = filters.child(
                        action_button_with_context(
                            pill_id.into(),
                            label,
                            label.into(),
                            Some(active),
                            Rc::new(move |_: &mut App| {
                                submit(Intent::Artifact(Command::Browse {
                                    revision,
                                    session_id: session_id.clone(),
                                    subpath: subpath.clone(),
                                    kind_filter: owned_kind.clone(),
                                    query: query.clone(),
                                }));
                            }),
                        )
                        .border_1()
                        .border_color(rgb(if active { palette.ink } else { palette.divider }))
                        .bg(rgb(if active {
                            palette.hover
                        } else {
                            palette.recess
                        }))
                        .text_xs()
                        .text_color(rgb(palette.ink)),
                    );
                }

                let mut rows = div()
                    .id("artifact-folder-rows")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&folder_scroll(drawer, subpath))
                    .gap_1();
                let last_selected = last_selected_entry(drawer, subpath);

                for (index, entry) in entries.iter().enumerate() {
                    let submit = submit.clone();
                    let session_id = session_id.clone();
                    let owned_entry = entry.clone();
                    let remember_session = session_id.clone();
                    let remember_resolved = drawer.resolved.clone();
                    let remember_subpath = subpath.to_owned();
                    let remember_path = entry.path.clone();
                    let is_last_selected = last_selected.as_deref() == Some(entry.path.as_str());
                    let row_label = if entry.kind == "directory" {
                        format!("{}/", entry.path)
                    } else {
                        entry.path.clone()
                    };
                    let row_meta = if entry.kind == "directory" {
                        "directory".to_owned()
                    } else {
                        format!("{} · {}", entry.kind, format_size(entry.size))
                    };
                    let row = div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(palette.ink))
                                .child(row_label.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(palette.tertiary_ink))
                                .child(row_meta),
                        );
                    rows = rows.child(
                        action_button_with_context(
                            format!("artifact-row-{index}"),
                            row,
                            row_label,
                            None,
                            Rc::new(move |_: &mut App| {
                                if let Some(resolved) = remember_resolved.as_ref() {
                                    remember_selected_entry(
                                        &remember_session,
                                        resolved,
                                        &remember_subpath,
                                        revision,
                                        &remember_path,
                                    );
                                }
                                submit(Intent::Artifact(Command::SelectEntry {
                                    revision,
                                    session_id: session_id.clone(),
                                    entry: owned_entry.clone(),
                                }));
                            }),
                        )
                        .when(is_last_selected, |row| {
                            row.debug_selector(|| "artifact-row-last-selected".into())
                        })
                        .border_1()
                        .border_color(rgb(if is_last_selected {
                            palette.accent_line
                        } else {
                            palette.divider
                        }))
                        .bg(rgb(if is_last_selected {
                            palette.selected
                        } else {
                            palette.sheet
                        }))
                        .hover(|s| s.bg(rgb(palette.hover))),
                    );
                }

                let showing = entries.len();
                let total = usize::try_from(*total_count).unwrap_or(showing);
                let summary = if *loading_more {
                    format!("Showing {showing} of {total} items · Reading more entries")
                } else if subpath.is_empty() {
                    format!("Showing {showing} of {total} items")
                } else {
                    format!("/{subpath} · Showing {showing} of {total} items")
                };

                let mut panel = div()
                    .id("artifact-folder-view")
                    .debug_selector(|| "artifact-folder-view".into())
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .p_3()
                    .child(filters)
                    .child(
                        div()
                            .id("artifact-folder-summary")
                            .text_xs()
                            .text_color(rgb(palette.secondary_ink))
                            .child(summary),
                    )
                    .child(rows);

                if next_cursor.is_some() && !*loading_more {
                    let submit = submit.clone();
                    let session_id = session_id.clone();
                    let remaining = total.saturating_sub(showing);
                    panel = panel.child(
                        action_button_with_context(
                            "artifact-load-more".into(),
                            format!("Load more ({remaining} remaining)"),
                            format!("Load more ({remaining} remaining)"),
                            None,
                            Rc::new(move |_: &mut App| {
                                submit(Intent::Artifact(Command::LoadMore {
                                    revision,
                                    session_id: session_id.clone(),
                                }));
                            }),
                        )
                        .border_1()
                        .border_color(rgb(palette.subtle))
                        .text_xs()
                        .text_color(rgb(palette.ink))
                        .hover(|s| s.bg(rgb(palette.hover))),
                    );
                }

                panel.into_any_element()
            }
        },
    };

    let expanded = drawer_expanded(&session_id, revision);
    div()
        .id("transcript-artifact-drawer")
        .debug_selector(|| "transcript-artifact-drawer".into())
        .role(Role::Dialog)
        .aria_label(format!("Artifact viewer: {title}"))
        .absolute()
        .top_3()
        .right_3()
        .bottom_3()
        .w(px(if expanded { 860. } else { 460. }))
        .max_w_full()
        .rounded(px(8.))
        .bg(rgb(palette.sheet))
        .border_1()
        .border_color(rgb(palette.subtle))
        .shadow(super::desk::lifted(palette))
        .flex()
        .flex_col()
        .min_h_0()
        .child(
            div()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(rgb(palette.divider))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(palette.ink))
                                .child(title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(palette.tertiary_ink))
                                .child(target_display),
                        ),
                )
                .child(header_actions),
        )
        .child(div().flex().flex_col().flex_1().min_h_0().child(body))
        .into_any_element()
}

thread_local! {
    static TEXT_SCROLL: RefCell<PositionBook<ScrollHandle>> = RefCell::new(PositionBook::new(16));
    static FOLDER_SCROLL: RefCell<PositionBook<ScrollHandle>> = RefCell::new(PositionBook::new(16));
    static FOLDER_LAST_SELECTED: RefCell<PositionBook<String>> = RefCell::new(PositionBook::new(16));
    static DRAWER_EXPANDED: RefCell<std::collections::HashSet<(String, u64)>> = RefCell::new(std::collections::HashSet::new());
}

fn drawer_expanded(session_id: &str, revision: u64) -> bool {
    DRAWER_EXPANDED.with_borrow(|set| set.contains(&(session_id.to_owned(), revision)))
}

fn toggle_drawer_expanded(session_id: &str, revision: u64) {
    DRAWER_EXPANDED.with_borrow_mut(|set| {
        let key = (session_id.to_owned(), revision);
        if !set.remove(&key) {
            set.insert(key);
        }
    });
}

fn clear_drawer_expanded(session_id: &str, revision: u64) {
    DRAWER_EXPANDED.with_borrow_mut(|set| {
        set.remove(&(session_id.to_owned(), revision));
    });
}

fn text_scroll(drawer: &ViewerState, preview: &FilePreview) -> ScrollHandle {
    let Some(resolved) = drawer.resolved.as_ref() else {
        return ScrollHandle::new();
    };
    let scope = position_scope(&drawer.session_id, resolved, &preview.rel_path);
    TEXT_SCROLL.with_borrow_mut(|book| match book.recall(&scope, &preview.revision) {
        Some(handle) => handle,
        None => {
            let handle = ScrollHandle::new();
            book.remember(&scope, &preview.revision, handle.clone());
            handle
        }
    })
}

fn folder_scroll(drawer: &ViewerState, subpath: &str) -> ScrollHandle {
    let Some(resolved) = drawer.resolved.as_ref() else {
        return ScrollHandle::new();
    };
    let scope = position_scope(&drawer.session_id, resolved, subpath);
    let revision = drawer.revision.to_string();
    FOLDER_SCROLL.with_borrow_mut(|book| match book.recall(&scope, &revision) {
        Some(handle) => handle,
        None => {
            let handle = ScrollHandle::new();
            book.remember(&scope, &revision, handle.clone());
            handle
        }
    })
}

fn remember_selected_entry(
    session_id: &str,
    resolved: &crate::artifact::ResolvedArtifact,
    subpath: &str,
    revision: u64,
    entry_path: &str,
) {
    let scope = position_scope(session_id, resolved, subpath);
    let revision = revision.to_string();
    FOLDER_LAST_SELECTED.with_borrow_mut(|book| {
        book.remember(&scope, &revision, entry_path.to_owned());
    });
}

fn last_selected_entry(drawer: &ViewerState, subpath: &str) -> Option<String> {
    let resolved = drawer.resolved.as_ref()?;
    let scope = position_scope(&drawer.session_id, resolved, subpath);
    let revision = drawer.revision.to_string();
    FOLDER_LAST_SELECTED.with_borrow_mut(|book| book.recall(&scope, &revision))
}

fn render_error_card(error: &ArtifactError, palette: ShellPalette) -> AnyElement {
    div()
        .id("artifact-error-card")
        .debug_selector(|| "artifact-error-card".into())
        .p_4()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(palette.danger_ink))
                .child(error.kind.label()),
        )
        .child(
            div()
                .text_sm()
                .text_color(rgb(palette.ink))
                .child(error.message.clone()),
        )
        .into_any_element()
}

fn render_file_preview(
    drawer: &ViewerState,
    preview: &FilePreview,
    palette: ShellPalette,
) -> AnyElement {
    let save = drawer.save.as_ref();
    let mut container = div()
        .id("artifact-file-preview")
        .debug_selector(|| "artifact-file-preview".into())
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .gap_2()
        .p_3()
        .child(
            div()
                .text_xs()
                .text_color(rgb(palette.secondary_ink))
                .child(format!(
                    "{} · {} · {} · {} · {}",
                    preview.rel_path,
                    content_kind_label(preview),
                    preview.kind,
                    preview.mime,
                    format_size(preview.size)
                )),
        );

    if let Some(save) = save {
        let (color, text) = match save {
            SaveState::Saving { name } => (
                palette.secondary_ink,
                format!("Saving {}…", crate::view::safe_text(name)),
            ),
            SaveState::Saved { name, path } => (
                palette.ink,
                format!(
                    "Saved {} to {}",
                    crate::view::safe_text(name),
                    crate::view::safe_text(path)
                ),
            ),
            SaveState::Failed { error, .. } => (
                palette.danger_ink,
                format!("{}: {}", error.kind.label(), error.message),
            ),
        };
        container = container.child(
            div()
                .id("artifact-save-status")
                .debug_selector(|| "artifact-save-status".into())
                .px_2()
                .py_1()
                .rounded(px(4.))
                .bg(rgb(palette.recess))
                .border_1()
                .border_color(rgb(palette.divider))
                .text_xs()
                .text_color(rgb(color))
                .child(text),
        );
    }

    match &preview.body {
        FileBody::Image { mime, bytes } => {
            if let Some(format) = image_format(mime) {
                let image = Arc::new(gpui::Image::from_bytes(format, bytes.clone()));
                container = container.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .rounded(px(6.))
                        .bg(rgb(palette.recess))
                        .p_2()
                        .child(
                            img(image)
                                .id("artifact-image-preview")
                                .object_fit(ObjectFit::Contain)
                                .w_full()
                                .h(px(320.)),
                        ),
                );
            } else {
                container = container.child(
                    div()
                        .p_3()
                        .rounded(px(6.))
                        .bg(rgb(palette.recess))
                        .text_sm()
                        .text_color(rgb(palette.ink))
                        .child("Image cannot be decoded safely in the preview drawer."),
                );
            }
        }
        FileBody::Text { text, truncated } => {
            container = container.child(
                div()
                    .id("artifact-text-preview")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&text_scroll(drawer, preview))
                    .rounded(px(6.))
                    .bg(rgb(palette.recess))
                    .p_3()
                    .text_xs()
                    .text_color(rgb(palette.ink))
                    .child(preview_text(text.clone().into())),
            );
            if *truncated {
                container = container.child(
                    div()
                        .text_xs()
                        .text_color(rgb(palette.warning_ink))
                        .child("Preview truncated at 512 KiB."),
                );
            }
        }
        FileBody::Metadata { note } => {
            container = container.child(
                div()
                    .id("artifact-metadata-preview")
                    .p_3()
                    .rounded(px(6.))
                    .bg(rgb(palette.recess))
                    .text_sm()
                    .text_color(rgb(palette.ink))
                    .child(note.clone()),
            );
        }
    }

    container.into_any_element()
}

fn preview_text(text: gpui::SharedString) -> gpui::Stateful<gpui::Div> {
    crate::gpui_view::says(gpui::div(), gpui::Role::Label, text)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::artifact::{ArtifactEntry, ArtifactErrorKind, ResolvedArtifact};

    fn task_file(session: &str, owner: &str, revision: &str) -> (ViewerState, FilePreview) {
        let resolved = ResolvedArtifact {
            artifact_id: format!("task:{owner}:notes"),
            owner_session_id: owner.into(),
            run_id: None,
            display_name: "notes.txt".into(),
            resolved_path: format!("/runtime/tasks/{owner}/notes.txt"),
            kind: "file".into(),
            mime: "text/plain".into(),
            size: 16,
            modified_ms: 1,
            revision: revision.into(),
            status: "ready".into(),
            report_entry: None,
            entry_count: None,
            actions: Vec::new(),
        };
        let preview = FilePreview {
            rel_path: "notes.txt".into(),
            name: "notes.txt".into(),
            kind: "file".into(),
            mime: "text/plain".into(),
            size: 16,
            revision: revision.into(),
            body: FileBody::Text {
                text: "0123456789abcdef".into(),
                truncated: false,
            },
        };
        let mut state = ViewerState::loading(3, session.into(), "notes.txt".into());
        state.resolved = Some(resolved);
        state.content = ViewerContent::File(preview.clone());
        (state, preview)
    }

    #[test]
    fn a_task_file_keeps_its_scroll_across_tabs_and_reconnect_until_scope_or_revision_changes() {
        let (focus, preview) = task_file("ses_main", "ses_owner", "v1:16:1");
        text_scroll(&focus, &preview).set_offset(gpui::point(px(0.), px(-120.)));

        let (board, preview_again) = task_file("ses_main", "ses_owner", "v1:16:1");
        assert_eq!(text_scroll(&board, &preview_again).offset().y, px(-120.));

        let (reconnected, preview_again) = task_file("ses_main", "ses_owner", "v1:16:1");
        assert_eq!(
            text_scroll(&reconnected, &preview_again).offset().y,
            px(-120.)
        );

        for (session, owner) in [("ses_other", "ses_owner"), ("ses_main", "ses_stranger")] {
            let (state, preview) = task_file(session, owner, "v1:16:1");
            assert_eq!(text_scroll(&state, &preview).offset().y, px(0.));
        }

        let (changed, changed_preview) = task_file("ses_main", "ses_owner", "v1:16:2");
        assert_eq!(text_scroll(&changed, &changed_preview).offset().y, px(0.));
        let (stale, stale_preview) = task_file("ses_main", "ses_owner", "v1:16:1");
        assert_eq!(text_scroll(&stale, &stale_preview).offset().y, px(0.));
    }

    #[test]
    fn artifact_preview_decodes_both_frames_of_animated_evidence() {
        for (mime, data) in [
            (
                "image/gif",
                &[
                    71, 73, 70, 56, 57, 97, 2, 0, 2, 0, 129, 0, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0,
                    0, 0, 33, 255, 11, 78, 69, 84, 83, 67, 65, 80, 69, 50, 46, 48, 3, 1, 0, 0, 0,
                    33, 249, 4, 0, 10, 0, 0, 0, 44, 0, 0, 0, 0, 2, 0, 2, 0, 0, 8, 6, 0, 1, 8, 4,
                    16, 16, 0, 33, 249, 4, 1, 10, 0, 1, 0, 44, 0, 0, 0, 0, 2, 0, 2, 0, 129, 0, 128,
                    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8, 6, 0, 1, 8, 4, 16, 16, 0, 59,
                ][..],
            ),
            (
                "image/webp",
                &[
                    82, 73, 70, 70, 132, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 88, 10, 0, 0, 0, 2,
                    0, 0, 0, 1, 0, 0, 1, 0, 0, 65, 78, 73, 77, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 65,
                    78, 77, 70, 40, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 0, 0, 100, 0, 0, 2, 86,
                    80, 56, 76, 15, 0, 0, 0, 47, 1, 64, 0, 0, 7, 16, 209, 255, 254, 7, 34, 162,
                    255, 1, 0, 65, 78, 77, 70, 40, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 0, 0,
                    100, 0, 0, 0, 86, 80, 56, 76, 15, 0, 0, 0, 47, 1, 64, 0, 0, 7, 80, 192, 136,
                    254, 7, 34, 162, 255, 1, 0,
                ][..],
            ),
        ] {
            assert!(crate::artifact::bounded_raster(mime, data));
            assert!(!crate::artifact::bounded_raster(mime, &data[..10]));
            if mime == "image/gif" {
                let mut large = data.to_vec();
                large[6..10].copy_from_slice(&[0xb8, 0x0b, 0xb8, 0x0b]);
                assert!(!crate::artifact::bounded_raster(mime, &large));
            }
            let format = image_format(mime).expect("animated evidence must render inline");
            let image = gpui::Image::from_bytes(format, data.to_vec());
            let decoded = image
                .to_image_data(gpui::SvgRenderer::new(Arc::new(())))
                .unwrap();
            assert_eq!(decoded.frame_count(), 2);
            assert_eq!(std::time::Duration::from(decoded.delay(0)).as_millis(), 100);
            assert!(!ui::previewable_image(mime, data.len() as u64));
        }
    }

    struct DrawerTestView {
        state: ui::State,
        submit: Rc<dyn Fn(Intent)>,
        palette: ShellPalette,
    }

    impl gpui::Render for DrawerTestView {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div().children(artifact_drawer_view(
                &self.state,
                self.submit.clone(),
                self.palette,
            ))
        }
    }

    #[test]
    fn artifact_drawer_shows_only_the_selected_session_on_the_live_connection() {
        let mut state = ui::State::default();
        state.chat.artifact = Some(task_file("ses_reader", "ses_child", "v1").0);
        let palette = crate::presentation::shell_palette("dark", true);
        let visible = |state: &ui::State| {
            artifact_drawer_view(
                state,
                Rc::new(|_| panic!("inspection dispatched a command")),
                palette,
            )
            .is_some()
        };
        state.chat.selected_session = Some("ses_reader".into());
        assert!(!visible(&state));
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 3,
            version: "v5".into(),
            pid: 1,
        };
        assert!(visible(&state));
        state.chat.selected_session = Some("ses_child".into());
        assert!(!visible(&state));
        state.chat.selected_session = Some("ses_reader".into());
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "v5".into(),
            pid: 1,
        };
        assert!(!visible(&state));
    }

    fn drawer_state(revision: u64) -> ui::State {
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision,
            version: "v5".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_owner".into());
        state
    }

    #[gpui::test]
    fn artifact_drawer_renders_folder_and_dispatches_step_back_on_escape(
        cx: &mut gpui::TestAppContext,
    ) {
        let palette = crate::presentation::shell_palette("dark", true);
        let actions: Rc<RefCell<Vec<Intent>>> = Rc::default();
        let submit_actions = actions.clone();
        let submit: Rc<dyn Fn(Intent)> = Rc::new(move |intent| {
            submit_actions.borrow_mut().push(intent);
        });

        let mut state = drawer_state(7);
        state.chat.artifact = Some(ViewerState {
            revision: 7,
            session_id: "ses_owner".into(),
            requested_path: "~/.ycoding/data/tasks/ses_owner/evidence-run4/".into(),
            title: "evidence-run4".into(),
            resolved: Some(ResolvedArtifact {
                artifact_id: "task:ses_owner:evidence-run4".into(),
                owner_session_id: "ses_owner".into(),
                run_id: Some("run4".into()),
                display_name: "evidence-run4".into(),
                resolved_path: "/runtime/tasks/ses_owner/evidence-run4".into(),
                kind: "directory".into(),
                mime: "inode/directory".into(),
                size: 0,
                modified_ms: 1,
                revision: "dir:v1".into(),
                status: "ready".into(),
                report_entry: Some("report/index.html".into()),
                entry_count: Some(312),
                actions: vec!["browse".into()],
            }),
            content: ViewerContent::Folder {
                subpath: String::new(),
                entries: vec![ArtifactEntry {
                    path: "videos/01.webm".into(),
                    name: "01.webm".into(),
                    kind: "video".into(),
                    mime: "video/webm".into(),
                    size: 1024,
                    modified_ms: 1,
                    revision: "v1:1024:1".into(),
                    thumbnail: None,
                }],
                total_count: 312,
                next_cursor: Some("v1:f:01.webm".into()),
                report_entry: Some("report/index.html".into()),
                kind_filter: String::new(),
                query: String::new(),
                directory_revision: "dir:v1".into(),
                loading_more: false,
                selected: None,
            },
            save: None,
        });

        let ui = super::super::transcript_selection::TranscriptUi::default();
        ui.begin(
            Some(7),
            Some("ses_owner"),
            Some("/workspace/app"),
            true,
            Some(submit.clone()),
            palette.selection,
        );

        let window = cx.add_window(move |_, _| DrawerTestView {
            state,
            submit: submit.clone(),
            palette,
        });
        cx.run_until_parked();
        assert!(ui.step_back());
        assert_eq!(
            actions.borrow().as_slice(),
            &[Intent::Artifact(Command::StepBack)]
        );
        window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
    }

    #[gpui::test]
    fn artifact_drawer_renders_error_states_without_filesystem_access(
        cx: &mut gpui::TestAppContext,
    ) {
        let palette = crate::presentation::shell_palette("dark", true);
        let submit: Rc<dyn Fn(Intent)> = Rc::new(|_| {});

        for (kind, message) in [
            (ArtifactErrorKind::Missing, "Artifact not found"),
            (ArtifactErrorKind::Expired, "Artifact grant expired"),
            (
                ArtifactErrorKind::Generating,
                "Artifact is still generating",
            ),
            (ArtifactErrorKind::Denied, "Artifact path is not allowed"),
            (
                ArtifactErrorKind::Changed,
                "Artifact revision changed. Refresh the preview.",
            ),
        ] {
            let mut state = drawer_state(3);
            state.chat.artifact = Some(ViewerState {
                revision: 3,
                session_id: "ses_owner".into(),
                requested_path: "evidence-run4/".into(),
                title: "evidence-run4".into(),
                resolved: None,
                content: ViewerContent::Error(ArtifactError::new(kind, message)),
                save: None,
            });
            let submit = submit.clone();
            let window = cx.add_window(move |_, _| DrawerTestView {
                state,
                submit: submit.clone(),
                palette,
            });
            cx.run_until_parked();
            window
                .update(cx, |_, window, _| window.remove_window())
                .unwrap();
        }
    }

    #[gpui::test]
    fn artifact_drawer_save_original_button_dispatches_prompt_and_renders_status(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::artifact::{SaveState, SaveTarget};

        let palette = crate::presentation::shell_palette("dark", true);
        let actions: Rc<RefCell<Vec<Intent>>> = Rc::default();
        let submit_actions = actions.clone();
        let submit: Rc<dyn Fn(Intent)> = Rc::new(move |intent| {
            submit_actions.borrow_mut().push(intent);
        });

        let mut state = drawer_state(9);
        state.chat.artifact = Some(ViewerState {
            revision: 9,
            session_id: "ses_owner".into(),
            requested_path: "~/.ycoding/data/tasks/ses_owner/evidence-run4/".into(),
            title: "evidence-run4".into(),
            resolved: Some(ResolvedArtifact {
                artifact_id: "task:ses_owner:evidence-run4".into(),
                owner_session_id: "ses_owner".into(),
                run_id: Some("run4".into()),
                display_name: "evidence-run4".into(),
                resolved_path: "/runtime/tasks/ses_owner/evidence-run4".into(),
                kind: "directory".into(),
                mime: "inode/directory".into(),
                size: 0,
                modified_ms: 1,
                revision: "dir:v1".into(),
                status: "ready".into(),
                report_entry: None,
                entry_count: Some(1),
                actions: vec!["browse".into()],
            }),
            content: ViewerContent::Folder {
                subpath: String::new(),
                entries: Vec::new(),
                total_count: 1,
                next_cursor: None,
                report_entry: None,
                kind_filter: String::new(),
                query: String::new(),
                directory_revision: "dir:v1".into(),
                loading_more: false,
                selected: Some(SelectedFileState::Ready(FilePreview {
                    rel_path: "videos/01.mp4".into(),
                    name: "01.mp4".into(),
                    kind: "video".into(),
                    mime: "video/mp4".into(),
                    size: 600_000,
                    revision: "v1:600000:9".into(),
                    body: FileBody::Metadata {
                        note: "01.mp4 (video/mp4, 585.9 KiB) cannot be rendered inline safely."
                            .into(),
                    },
                })),
            },
            save: None,
        });

        let (view, window) = cx.add_window_view(move |_, _| DrawerTestView {
            state,
            submit: submit.clone(),
            palette,
        });
        window.run_until_parked();
        assert!(
            window.debug_bounds("artifact-drawer-play").is_some(),
            "supported media needs a native playback action"
        );
        let play = window.debug_bounds("artifact-drawer-play").unwrap();
        window.simulate_click(play.center(), Default::default());
        let Some(Intent::Artifact(Command::Play(source))) = actions.borrow_mut().pop() else {
            panic!("expected native media request")
        };
        let end = source.request(source.size - 73, 1_048_576).unwrap();
        assert_eq!(end.length, 73);
        assert_eq!(end.offset, source.size - 73);
        assert_eq!(end.resource, source.target.resource);
        assert_eq!(end.expected_revision, source.target.expected_revision);
        assert!(source.request(source.size, 1).is_none());
        assert_eq!(
            source.request(0, u32::MAX).unwrap().length,
            crate::artifact::READ_CHUNK_BYTES
        );
        let save_btn = window
            .debug_bounds("artifact-drawer-save-original")
            .expect("Save original button must render for previewed file");
        window.simulate_click(save_btn.center(), Default::default());
        assert_eq!(
            actions.borrow().as_slice(),
            &[Intent::Artifact(Command::PromptSaveOriginal {
                revision: 9,
                session_id: "ses_owner".into(),
                target: SaveTarget {
                    artifact_id: "task:ses_owner:evidence-run4".into(),
                    resolved_path: "/runtime/tasks/ses_owner/evidence-run4".into(),
                    resource: Some("videos/01.mp4".into()),
                    name: "01.mp4".into(),
                    expected_revision: Some("v1:600000:9".into()),
                },
            })]
        );

        actions.borrow_mut().clear();
        window.update(|_, cx| {
            view.update(cx, |drawer, cx| {
                drawer.state.chat.artifact.as_mut().unwrap().save = Some(SaveState::Saving {
                    name: "01.mp4".into(),
                });
                cx.notify();
            });
        });
        window.run_until_parked();
        assert!(window.debug_bounds("artifact-save-status").is_some());
        let busy_btn = window
            .debug_bounds("artifact-drawer-save-original")
            .expect("Save original button remains visible while saving");
        window.simulate_click(busy_btn.center(), Default::default());
        assert!(actions.borrow().is_empty());
    }

    #[gpui::test]
    fn every_artifact_header_control_is_reached_and_activated_by_keyboard(
        cx: &mut gpui::TestAppContext,
    ) {
        let palette = crate::presentation::shell_palette("dark", true);
        let actions: Rc<RefCell<Vec<Intent>>> = Rc::default();
        let submit_actions = actions.clone();
        let submit: Rc<dyn Fn(Intent)> = Rc::new(move |intent| {
            submit_actions.borrow_mut().push(intent);
        });

        let mut state = drawer_state(11);
        let (mut viewer, mut preview) = task_file("ses_owner", "ses_owner", "v1:16:1");
        preview.mime = "video/mp4".into();
        preview.body = FileBody::Metadata {
            note: "video".into(),
        };
        viewer.revision = 11;
        viewer.content = ViewerContent::File(preview);
        state.chat.artifact = Some(viewer);

        let (_, window) = cx.add_window_view(move |_, _| DrawerTestView {
            state,
            submit: submit.clone(),
            palette,
        });
        window.run_until_parked();
        for _ in 0..8 {
            window.update(|window, cx| window.focus_next(cx));
            window.simulate_keystrokes("enter");
            window.run_until_parked();
        }

        let sent = actions.borrow();
        assert!(
            sent.iter()
                .any(|intent| matches!(intent, Intent::Artifact(Command::Play(_))))
        );
        assert!(
            sent.iter().any(|intent| matches!(
                intent,
                Intent::Artifact(Command::PromptSaveOriginal { .. })
            ))
        );
        assert!(
            sent.iter()
                .any(|intent| matches!(intent, Intent::Artifact(Command::Close)))
        );
    }

    #[gpui::test]
    fn artifact_folder_filters_rows_and_paging_are_reached_and_activated_by_keyboard(
        cx: &mut gpui::TestAppContext,
    ) {
        let palette = crate::presentation::shell_palette("dark", true);
        let actions: Rc<RefCell<Vec<Intent>>> = Rc::default();
        let submit_actions = actions.clone();
        let submit: Rc<dyn Fn(Intent)> = Rc::new(move |intent| {
            submit_actions.borrow_mut().push(intent);
        });

        let mut state = drawer_state(13);
        let (mut viewer, _) = task_file("ses_owner", "ses_owner", "v1:16:1");
        viewer.revision = 13;
        viewer.content = ViewerContent::Folder {
            subpath: String::new(),
            entries: vec![ArtifactEntry {
                path: "videos".into(),
                name: "videos".into(),
                kind: "directory".into(),
                mime: "inode/directory".into(),
                size: 0,
                modified_ms: 1,
                revision: "v1:0:1".into(),
                thumbnail: None,
            }],
            total_count: 2,
            next_cursor: Some("v1:d:videos".into()),
            report_entry: None,
            kind_filter: String::new(),
            query: String::new(),
            directory_revision: "dir:v1".into(),
            loading_more: false,
            selected: None,
        };
        state.chat.artifact = Some(viewer);

        let (_, window) = cx.add_window_view(move |_, _| DrawerTestView {
            state,
            submit: submit.clone(),
            palette,
        });
        window.run_until_parked();
        for _ in 0..24 {
            window.update(|window, cx| window.focus_next(cx));
            window.simulate_keystrokes("enter");
            window.run_until_parked();
        }

        let sent = actions.borrow();
        assert!(sent.iter().any(|intent| matches!(
            intent,
            Intent::Artifact(Command::Browse { kind_filter, .. }) if kind_filter == "video"
        )));
        assert!(sent.iter().any(|intent| matches!(
            intent,
            Intent::Artifact(Command::SelectEntry { entry, .. }) if entry.path == "videos"
        )));
        assert!(
            sent.iter()
                .any(|intent| matches!(intent, Intent::Artifact(Command::LoadMore { .. })))
        );
    }

    #[gpui::test]
    fn artifact_drawer_toggles_expanded_width_and_resets_on_close(cx: &mut gpui::TestAppContext) {
        let palette = crate::presentation::shell_palette("dark", true);
        let submit: Rc<dyn Fn(Intent)> = Rc::new(|_| {});

        let mut state = drawer_state(3);
        let (viewer, _) = task_file("ses_owner", "ses_owner", "v1:16:1");
        state.chat.artifact = Some(viewer);

        let (_, window) = cx.add_window_view(move |_, _| DrawerTestView {
            state,
            submit: submit.clone(),
            palette,
        });
        window.run_until_parked();

        let initial_width = f32::from(
            window
                .debug_bounds("transcript-artifact-drawer")
                .expect("drawer must render")
                .size
                .width,
        );
        let expand = window
            .debug_bounds("artifact-drawer-expand")
            .expect("drawer expand button must render");
        window.simulate_click(expand.center(), Default::default());
        window.run_until_parked();

        let expanded_width = f32::from(
            window
                .debug_bounds("transcript-artifact-drawer")
                .expect("drawer must stay mounted after expand")
                .size
                .width,
        );
        assert!(
            expanded_width > initial_width,
            "expected expanded drawer width {expanded_width} > initial {initial_width}"
        );

        let collapse = window
            .debug_bounds("artifact-drawer-expand")
            .expect("drawer collapse button must remain accessible");
        window.simulate_click(collapse.center(), Default::default());
        window.run_until_parked();

        let restored_width = f32::from(
            window
                .debug_bounds("transcript-artifact-drawer")
                .expect("drawer must remain mounted after collapse")
                .size
                .width,
        );
        assert!((restored_width - initial_width).abs() < 1.);
    }

    #[test]
    fn content_kind_label_distinguishes_text_image_web_audio_video_and_metadata() {
        let make = |mime: &str, body: FileBody| FilePreview {
            rel_path: "sample".into(),
            name: "sample".into(),
            kind: "file".into(),
            mime: mime.into(),
            size: 42,
            revision: "v1".into(),
            body,
        };
        assert_eq!(
            content_kind_label(&make(
                "text/plain",
                FileBody::Text {
                    text: "hi".into(),
                    truncated: false
                }
            )),
            "Text"
        );
        assert_eq!(
            content_kind_label(&make(
                "text/html",
                FileBody::Text {
                    text: "<p>ok</p>".into(),
                    truncated: false
                }
            )),
            "Web / report"
        );
        assert_eq!(
            content_kind_label(&make(
                "image/png",
                FileBody::Image {
                    mime: "image/png".into(),
                    bytes: vec![1]
                }
            )),
            "Image"
        );
        assert_eq!(
            content_kind_label(&make(
                "audio/mpeg",
                FileBody::Metadata {
                    note: "Playable audio".into()
                }
            )),
            "Audio"
        );
        assert_eq!(
            content_kind_label(&make(
                "video/mp4",
                FileBody::Metadata {
                    note: "Playable video".into()
                }
            )),
            "Video"
        );
        assert_eq!(
            content_kind_label(&make(
                "application/octet-stream",
                FileBody::Metadata {
                    note: "Binary".into()
                }
            )),
            "Metadata only"
        );
    }

    #[test]
    fn folder_last_selected_persists_per_scope_and_revision_only() {
        let (viewer, _) = task_file("ses_sel", "ses_owner", "v1:16:1");
        let resolved = viewer.resolved.as_ref().unwrap();
        remember_selected_entry("ses_sel", resolved, "reports", 3, "reports/index.html");
        assert_eq!(
            last_selected_entry(&viewer, "reports").as_deref(),
            Some("reports/index.html")
        );
        assert_eq!(last_selected_entry(&viewer, "other"), None);

        let (other_session, _) = task_file("ses_other", "ses_owner", "v1:16:1");
        assert_eq!(last_selected_entry(&other_session, "reports"), None);
    }
}

#[cfg(test)]
mod spoken_tests {
    use super::*;
    use crate::gpui_view::spoken_log;

    #[test]
    fn a_previewed_text_artifact_is_heard() {
        spoken_log::take();
        let _text = preview_text("release notes".into());
        assert_eq!(spoken_log::names(), ["release notes"]);
    }
}
