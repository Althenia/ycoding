use std::{cell::RefCell, rc::Rc, sync::Arc};

use gpui::{AnyElement, ImageFormat, ObjectFit, Role, ScrollHandle, div, img, prelude::*, px, rgb};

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

fn image_format(mime: &str) -> Option<ImageFormat> {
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

pub(crate) fn artifact_drawer_view(
    state: &ui::State,
    submit: Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Option<AnyElement> {
    let drawer = state.chat.artifact.as_ref()?;
    Some(render_drawer(drawer, submit, palette))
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
        header_actions = header_actions.child(
            div()
                .id("artifact-drawer-back")
                .cursor_pointer()
                .px_2()
                .py_1()
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(palette.subtle))
                .text_xs()
                .text_color(rgb(palette.ink))
                .hover(|s| s.bg(rgb(palette.hover)))
                .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                    submit(Intent::Artifact(Command::StepBack));
                    cx.stop_propagation();
                })
                .child("Back"),
        );
    }

    if let Some(report_entry) = report_entry {
        let submit = submit.clone();
        let session_id = session_id.clone();
        header_actions = header_actions.child(
            div()
                .id("artifact-drawer-open-report")
                .cursor_pointer()
                .px_2()
                .py_1()
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(palette.subtle))
                .text_xs()
                .text_color(rgb(palette.ink))
                .hover(|s| s.bg(rgb(palette.hover)))
                .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                    submit(Intent::Artifact(Command::OpenReport {
                        revision,
                        session_id: session_id.clone(),
                        report_entry: report_entry.clone(),
                    }));
                    cx.stop_propagation();
                })
                .child("Open report"),
        );
    }

    if let Some(source) = drawer.media_source() {
        let submit = submit.clone();
        header_actions = header_actions.child(
            div()
                .id("artifact-drawer-play")
                .debug_selector(|| "artifact-drawer-play".into())
                .cursor_pointer()
                .px_2()
                .py_1()
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(palette.subtle))
                .text_xs()
                .text_color(rgb(palette.ink))
                .hover(|s| s.bg(rgb(palette.hover)))
                .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                    submit(Intent::Artifact(Command::Play(source.clone())));
                    cx.stop_propagation();
                })
                .child("Play"),
        );
    }
    if let Some(target) = drawer.active_save_target() {
        let saving = matches!(drawer.save, Some(SaveState::Saving { .. }));
        let mut button = div()
            .id("artifact-drawer-save-original")
            .debug_selector(|| "artifact-drawer-save-original".into())
            .px_2()
            .py_1()
            .rounded(px(4.))
            .border_1()
            .border_color(rgb(palette.subtle))
            .text_xs()
            .text_color(rgb(if saving {
                palette.secondary_ink
            } else {
                palette.ink
            }))
            .child(if saving { "Saving…" } else { "Save original" });
        if !saving {
            let submit = submit.clone();
            let session_id = session_id.clone();
            button = button
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette.hover)))
                .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                    submit(Intent::Artifact(Command::PromptSaveOriginal {
                        revision,
                        session_id: session_id.clone(),
                        target: target.clone(),
                    }));
                    cx.stop_propagation();
                });
        }
        header_actions = header_actions.child(button);
    }

    {
        let submit = submit.clone();
        header_actions = header_actions.child(
            div()
                .id("artifact-drawer-close")
                .cursor_pointer()
                .px_2()
                .py_1()
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(palette.subtle))
                .text_xs()
                .text_color(rgb(palette.ink))
                .hover(|s| s.bg(rgb(palette.hover)))
                .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                    submit(Intent::Artifact(Command::Close));
                    cx.stop_propagation();
                })
                .child("Close"),
        );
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
                        div()
                            .id(pill_id)
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(rgb(if active { palette.ink } else { palette.divider }))
                            .bg(rgb(if active {
                                palette.hover
                            } else {
                                palette.recess
                            }))
                            .text_xs()
                            .text_color(rgb(palette.ink))
                            .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                                submit(Intent::Artifact(Command::Browse {
                                    revision,
                                    session_id: session_id.clone(),
                                    subpath: subpath.clone(),
                                    kind_filter: owned_kind.clone(),
                                    query: query.clone(),
                                }));
                                cx.stop_propagation();
                            })
                            .child(label),
                    );
                }

                let mut rows = div()
                    .id("artifact-folder-rows")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_1();

                for (index, entry) in entries.iter().enumerate() {
                    let submit = submit.clone();
                    let session_id = session_id.clone();
                    let owned_entry = entry.clone();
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
                    rows = rows.child(
                        div()
                            .id(("artifact-row", index))
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(rgb(palette.divider))
                            .hover(|s| s.bg(rgb(palette.hover)))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                                submit(Intent::Artifact(Command::SelectEntry {
                                    revision,
                                    session_id: session_id.clone(),
                                    entry: owned_entry.clone(),
                                }));
                                cx.stop_propagation();
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(palette.ink))
                                    .child(row_label),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(palette.tertiary_ink))
                                    .child(row_meta),
                            ),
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
                        div()
                            .id("artifact-load-more")
                            .cursor_pointer()
                            .px_3()
                            .py_1()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(rgb(palette.subtle))
                            .text_xs()
                            .text_color(rgb(palette.ink))
                            .hover(|s| s.bg(rgb(palette.hover)))
                            .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                                submit(Intent::Artifact(Command::LoadMore {
                                    revision,
                                    session_id: session_id.clone(),
                                }));
                                cx.stop_propagation();
                            })
                            .child(format!("Load more ({remaining} remaining)")),
                    );
                }

                panel.into_any_element()
            }
        },
    };

    div()
        .id("transcript-artifact-drawer")
        .debug_selector(|| "transcript-artifact-drawer".into())
        .role(Role::Dialog)
        .aria_label(format!("Artifact viewer: {title}"))
        .absolute()
        .top_3()
        .right_3()
        .bottom_3()
        .w(px(460.))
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
                    "{} · {} · {} · {}",
                    preview.rel_path,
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
                    .child(text.clone()),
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

        let mut state = ui::State::default();
        state.chat.selected_session = Some("ses_owner".into());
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
            let mut state = ui::State::default();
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

        let mut state = ui::State::default();
        state.chat.selected_session = Some("ses_owner".into());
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
}
