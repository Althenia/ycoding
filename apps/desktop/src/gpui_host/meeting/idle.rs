use super::{Action, Controls, RecapTab, Screen, caption, row, title, visuals};
use crate::{
    gpui_view::SceneProbe,
    meeting::{Notes, Preferences, Recent, Segment, SourceKind},
    presentation::ShellPalette,
    view,
};
use async_channel::Sender;
use gpui::{Div, FontWeight, Role, ScrollHandle, Stateful, div, prelude::*, px, rgb};
use std::{collections::HashSet, rc::Rc};

pub(super) struct IdleData<'a> {
    pub screen: Screen,
    pub prefs: &'a Preferences,
    pub pref_notice: Option<&'a str>,
    pub readiness: &'a str,
    pub ready: bool,
    pub selected_segment: Option<&'a str>,
    pub recents: &'a [Recent],
    pub selected_recent: Option<&'a Recent>,
    pub recent_notes: Option<&'a Notes>,
    pub read_issue: Option<&'a str>,
    pub notice: Option<&'a str>,
    pub search_query: &'a str,
    pub transcript_query: &'a str,
    pub ask_query: &'a str,
    pub ask_notice: Option<&'a str>,
    pub copy_notice: Option<&'a str>,
    pub start_notice: Option<&'a str>,
    pub recap_tab: RecapTab,
    pub source_picker_open: bool,
    pub link_editor_open: bool,
    pub export_menu_open: bool,
    pub transcript_search_open: bool,
    pub rename_open: bool,
    pub bookmarks: &'a HashSet<String>,
    pub connected: bool,
    pub has_directory: bool,
    pub busy: bool,
    pub reading: bool,
    pub animate: bool,
}

impl IdleData<'_> {
    pub(super) fn can_read(&self) -> bool {
        self.connected && self.has_directory && !self.reading && !self.busy
    }
}

fn meta_dot(p: ShellPalette) -> Div {
    div().size(px(3.)).rounded_full().bg(rgb(p.tertiary_ink))
}

fn ask_entry_bar(id: &'static str, controls: &Controls<'_>) -> Stateful<Div> {
    let p = controls.palette;
    let tx = controls.tx.clone();
    let body = div()
        .flex()
        .flex_1()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .w_full()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(14.))
                .text_color(rgb(p.tertiary_ink))
                .child("Ask about this meeting…"),
        )
        .child(
            div()
                .size(px(34.))
                .rounded_full()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .bg(super::super::shell::alpha(p.accent_graphic, 0.2))
                .text_color(rgb(p.accent_graphic))
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .child("↑"),
        );
    crate::gpui_view::action_button_with_body(
        id.to_owned(),
        body,
        "Ask about this meeting".to_owned(),
        None,
        Rc::new(move || {
            let _ = tx.try_send(super::super::Action::Meeting(Action::OpenScreen(26)));
        }),
    )
    .flex()
    .flex_none()
    .items_center()
    .justify_between()
    .gap(px(8.))
    .min_h(px(52.))
    .mt(px(10.))
    .pl(px(16.))
    .pr(px(10.))
    .py(px(8.))
    .rounded(px(16.))
    .border_1()
    .border_color(rgb(p.divider))
    .bg(rgb(p.recess))
    .hover(move |style| style.border_color(rgb(p.accent_graphic)))
}

pub(super) fn render_segment_row(
    segment: &Segment,
    is_selected: bool,
    is_bookmarked: bool,
    tx: &async_channel::Sender<super::super::Action>,
    p: ShellPalette,
) -> Stateful<Div> {
    let actor = visuals::actor_ink(segment.source.as_deref(), p);
    let select_tx = tx.clone();
    let select_id = segment.id.clone();
    let mark_tx = tx.clone();
    let mark_id = segment.id.clone();
    let safe_id = view::safe_text(&segment.id);
    let stamp = visuals::clock_label(segment.start_ms);
    let mut meta_parts = vec![format!("{} · {stamp}", segment.source_label())];
    if let Some(source) = &segment.source {
        meta_parts.push(source.clone());
    }
    let select_btn = crate::gpui_view::action_button(
        format!("meeting-line-{}", segment.id),
        meta_parts.join(" · "),
        segment.text.clone(),
        Some(is_selected),
        Rc::new(move || {
            let _ = select_tx.try_send(super::super::Action::Meeting(Action::SelectSegment(
                select_id.clone(),
            )));
        }),
    )
    .text_size(px(12.))
    .text_color(rgb(actor))
    .font_weight(FontWeight::MEDIUM)
    .px_1()
    .min_h(px(24.));
    let mark_btn = crate::gpui_view::action_button(
        format!("meeting-bookmark-{}", segment.id),
        if is_bookmarked {
            "Saved".to_owned()
        } else {
            "Mark".to_owned()
        },
        if is_bookmarked {
            "Remove bookmark"
        } else {
            "Bookmark this line"
        }
        .into(),
        Some(is_bookmarked),
        Rc::new(move || {
            let _ = mark_tx.try_send(super::super::Action::Meeting(Action::ToggleBookmark(
                mark_id.clone(),
            )));
        }),
    )
    .scene_probe(&format!("meeting-bookmark-{safe_id}"))
    .px_2()
    .min_h(px(24.))
    .rounded(px(6.))
    .text_size(px(11.))
    .text_color(rgb(if is_bookmarked {
        p.note_graphic
    } else {
        p.tertiary_ink
    }))
    .when(is_bookmarked, |btn| {
        btn.bg(super::super::shell::alpha(p.note_graphic, 0.14))
    });
    let key = format!("meeting-segment-{safe_id}");
    let selector = key.clone();
    div()
        .id(key)
        .debug_selector(move || selector.clone())
        .flex()
        .flex_none()
        .items_start()
        .gap(px(14.))
        .w_full()
        .px(px(10.))
        .py(px(8.))
        .rounded(px(10.))
        .when(segment.source.as_deref() == Some("gap"), |el| {
            el.bg(rgb(p.warning_tonal))
        })
        .when(is_selected, |el| {
            el.bg(super::super::shell::alpha(p.accent_graphic, 0.10))
                .border_l_2()
                .border_color(rgb(p.accent_graphic))
        })
        .child({
            let byline_id = format!("meeting-byline-{safe_id}");
            let byline_sel = byline_id.clone();
            visuals::byline_badge(segment.source.as_deref(), p)
                .debug_selector(move || byline_sel.clone())
                .scene_probe(&byline_id)
        })
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .flex_wrap()
                        .child(select_btn)
                        .child(div().flex_1())
                        .child(mark_btn),
                )
                .child(
                    div()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(15.))
                        .line_height(px(23.))
                        .text_color(rgb(p.ink))
                        .child(meeting_words(segment.text.clone())),
                ),
        )
}

pub(super) fn render_note_card(
    index: usize,
    item: &crate::meeting::Finding,
    segments: &[Segment],
    tx: &async_channel::Sender<super::super::Action>,
    p: ShellPalette,
) -> Stateful<Div> {
    let tone = match item.status.to_ascii_lowercase().as_str() {
        s if s.contains("decision") => p.accent_graphic,
        s if s.contains("action") => p.info_graphic,
        s if s.contains("question") => p.note_graphic,
        _ => p.secondary_ink,
    };
    let mut head = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(tone))
                .child(item.status.clone()),
        );
    if !item.segment_ids.is_empty() {
        head = head.child(row().children(item.segment_ids.iter().map(|seg_id| {
            let safe = view::safe_text(seg_id);
            if let Some(seg) = segments.iter().find(|s| &s.id == seg_id) {
                let stamp = visuals::clock_label(seg.start_ms);
                let jump_tx = tx.clone();
                let jump_id = seg_id.clone();
                visuals::stamp_chip(
                    format!("meeting-jump-seg-{safe}"),
                    stamp,
                    Rc::new(move || {
                        let _ = jump_tx.try_send(super::super::Action::Meeting(
                            Action::JumpToSegment(jump_id.clone()),
                        ));
                    }),
                    p,
                )
                .into_any_element()
            } else {
                div()
                    .id(format!("meeting-missing-seg-{safe}"))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(p.divider))
                    .child(caption(format!("{safe} · unavailable"), p))
                    .into_any_element()
            }
        })));
    }
    let card_sel = format!("meeting-note-card-{index}");
    div()
        .id(format!("meeting-note-card-{index}"))
        .debug_selector(move || card_sel.clone())
        .scene_probe(&format!("meeting-note-card-{index}"))
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(6.))
        .p(px(12.))
        .rounded(px(10.))
        .bg(rgb(p.recess))
        .border_1()
        .border_color(rgb(p.divider))
        .child(head)
        .child(
            div()
                .min_w_0()
                .whitespace_normal()
                .text_size(px(14.))
                .line_height(px(21.))
                .text_color(rgb(p.ink))
                .child(meeting_words(item.text.clone())),
        )
}

pub(super) fn meeting_words(text: String) -> Stateful<Div> {
    crate::gpui_view::says(div().min_w_0().whitespace_normal(), Role::Label, text)
}

fn page_head(heading: impl Into<gpui::SharedString>, right: Div, p: ShellPalette) -> Stateful<Div> {
    titled_head(heading, None, right, p)
}

fn rename_pencil(open: bool, p: ShellPalette, tx: &Sender<super::super::Action>) -> Stateful<Div> {
    let tx = tx.clone();
    crate::gpui_view::action_button_with_body(
        "meeting-recap-pencil".into(),
        div().child(super::super::icons::icon(
            super::super::icons::Icon::Edit,
            16.,
            p.secondary_ink,
        )),
        "Rename meeting".into(),
        Some(open),
        Rc::new(move || {
            let _ = tx.try_send(super::super::Action::Meeting(Action::RenameEditor(!open)));
        }),
    )
    .debug_selector(|| "meeting-recap-pencil".into())
}

fn rename_editor(
    row: Div,
    meeting_id: String,
    enabled: bool,
    tx: &Sender<super::super::Action>,
) -> Stateful<Div> {
    let tx = tx.clone();
    div()
        .id("meeting-recap-rename-editor")
        .debug_selector(|| "meeting-recap-rename-editor".into())
        .capture_key_down(move |event, _, cx| {
            let action = match event.keystroke.key.as_str() {
                "escape" => Action::RenameEditor(false),
                "enter" if enabled => Action::RenameRecent(meeting_id.clone()),
                _ => return,
            };
            cx.stop_propagation();
            let _ = tx.try_send(super::super::Action::Meeting(action));
        })
        .child(row)
}

fn titled_head(
    heading: impl Into<gpui::SharedString>,
    beside: Option<Stateful<Div>>,
    right: Div,
    p: ShellPalette,
) -> Stateful<Div> {
    div()
        .id("meeting-head")
        .debug_selector(|| "meeting-head".into())
        .scene_probe("meeting-head")
        .flex()
        .flex_none()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .min_h(px(42.))
        .w_full()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .min_w_0()
                .child(
                    div()
                        .text_size(px(24.))
                        .line_height(px(30.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.ink))
                        .child(heading.into()),
                )
                .children(beside),
        )
        .child(right)
}

fn idle_controls_bar(
    prefs: &Preferences,
    paused: bool,
    status_word: &'static str,
    controls: &Controls<'_>,
) -> Stateful<Div> {
    let p = controls.palette;
    let dot_color = if paused {
        p.warning_graphic
    } else {
        p.tertiary_ink
    };
    visuals::controls_card(p, paused, false)
        .id("meeting-controls-card")
        .debug_selector(|| "meeting-controls-card".into())
        .scene_probe("meeting-controls-card")
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(14.))
                .px(px(6.))
                .child(div().size(px(9.)).rounded_full().bg(rgb(dot_color)))
                .child(
                    super::super::shell::mono()
                        .text_size(px(22.))
                        .line_height(px(26.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(if paused { p.warning_ink } else { p.ink }))
                        .child("00:00"),
                ),
        )
        .child(visuals::divider_v(32., p))
        .child(if paused {
            div()
                .id("meeting-paused-label")
                .debug_selector(|| "meeting-paused-label".into())
                .scene_probe("meeting-paused-label")
                .flex()
                .flex_1()
                .min_w(px(120.))
                .items_center()
                .text_size(px(15.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.warning_ink))
                .child("Paused")
        } else {
            div()
                .id("meeting-idle-meter")
                .debug_selector(|| "meeting-idle-meter".into())
                .scene_probe("meeting-idle-meter")
                .flex()
                .flex_1()
                .min_w(px(120.))
                .items_center()
                .gap(px(12.))
                .child(visuals::level_meter(
                    "meeting-idle-meter",
                    40,
                    3,
                    None,
                    40.,
                    p,
                    false,
                    true,
                ))
                .child(caption(status_word, p))
        })
        .child(visuals::divider_v(32., p))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .child(controls.button(
                    "bar-source",
                    prefs.source.label(),
                    Action::OpenScreen(42),
                    true,
                    None,
                ))
                .child(visuals::divider_v(20., p))
                .child(controls.button(
                    "bar-mic",
                    if prefs.include_mic {
                        "Mic on"
                    } else {
                        "Mic off"
                    },
                    Action::ToggleMic,
                    true,
                    Some(prefs.include_mic),
                )),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .child(
                    controls
                        .button(
                            if paused { "idle-resume" } else { "idle-pause" },
                            if paused { "Resume" } else { "Pause" },
                            Action::OpenScreen(if paused { 24 } else { 25 }),
                            false,
                            None,
                        )
                        .min_h(px(40.))
                        .min_w(px(96.))
                        .rounded(px(12.)),
                )
                .child(
                    controls
                        .button("idle-stop", "Stop", Action::Close, false, None)
                        .min_h(px(40.))
                        .min_w(px(96.))
                        .rounded(px(12.))
                        .text_color(rgb(p.danger_ink))
                        .bg(super::super::shell::alpha(p.danger_graphic, 0.12))
                        .border_1()
                        .border_color(super::super::shell::alpha(p.danger_graphic, 0.35)),
                ),
        )
}

fn empty_two_col_grid(left: Div, right: Div) -> Stateful<Div> {
    div()
        .id("meeting-live-grid")
        .debug_selector(|| "meeting-live-grid".into())
        .scene_probe("meeting-live-grid")
        .flex()
        .flex_wrap()
        .flex_1()
        .min_h(px(360.))
        .w_full()
        .gap(px(32.))
        .child(
            left.id("meeting-transcript-pane")
                .debug_selector(|| "meeting-transcript-pane".into())
                .scene_probe("meeting-transcript-pane")
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(320.))
                .gap(px(12.)),
        )
        .child(
            right
                .id("meeting-notes-pane")
                .debug_selector(|| "meeting-notes-pane".into())
                .scene_probe("meeting-notes-pane")
                .w(px(380.))
                .max_w_full()
                .flex_none(),
        )
}

pub(super) fn render_home(
    data: &IdleData<'_>,
    search_field: Div,
    link_field: Option<Div>,
    controls: &Controls<'_>,
    engineering: Option<super::engineering::Home>,
) -> Div {
    let p = controls.palette;
    let visible: Vec<_> = data
        .recents
        .iter()
        .filter(|item| item.matches(data.search_query))
        .collect();

    let source_btn = controls
        .button(
            "home-source",
            data.prefs.source.label(),
            Action::ToggleSourcePicker,
            true,
            Some(data.source_picker_open),
        )
        .px(px(12.))
        .min_h(px(38.))
        .rounded(px(10.))
        .child(super::super::icons::icon(
            visuals::source_icon(data.prefs.source),
            16.,
            p.ink,
        ));
    let mic_btn = controls
        .button(
            "home-mic",
            if data.prefs.include_mic {
                "Mic on"
            } else {
                "Mic off"
            },
            Action::ToggleMic,
            true,
            Some(data.prefs.include_mic),
        )
        .px(px(12.))
        .min_h(px(38.))
        .rounded(px(10.));
    let link_btn = controls
        .button(
            "home-link",
            if engineering.is_some() {
                "Join Google Meet"
            } else {
                "Add Meet link"
            },
            Action::ToggleLinkEditor,
            true,
            Some(data.link_editor_open),
        )
        .px(px(12.))
        .min_h(px(38.))
        .rounded(px(10.));
    let can_start = data.connected
        && data.has_directory
        && data.ready
        && !data.busy
        && engineering.as_ref().is_none_or(|extra| extra.compatible);
    let start_ink = if can_start && engineering.is_some() {
        p.on_accent
    } else {
        p.accent_graphic
    };
    let start_btn = if let Some(extra) = &engineering {
        controls
            .accent_button(
                "home-start",
                if extra.joining {
                    "Join Google Meet"
                } else {
                    "Start recording"
                },
                Action::StartRecording,
                can_start,
            )
            .h(px(44.))
            .min_w(px(154.))
            .rounded(px(7.))
            .px(px(14.))
            .text_size(px(14.))
    } else {
        controls
            .button(
                "home-start",
                "Start recording",
                Action::StartRecording,
                can_start,
                Some(true),
            )
            .h(px(54.))
            .min_w(px(226.))
            .px(px(24.))
            .rounded(px(17.))
            .text_size(px(17.))
            .bg(super::super::shell::alpha(p.accent_graphic, 0.18))
    };
    let start_btn = start_btn
        .gap(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .border_1()
        .border_color(super::super::shell::alpha(p.accent_graphic, 0.48))
        .child(
            div()
                .size(px(18.))
                .rounded_full()
                .border_2()
                .border_color(rgb(start_ink))
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(8.)).rounded_full().bg(rgb(start_ink))),
        );

    let mut hero = div()
        .id("meeting-home-hero")
        .debug_selector(|| "meeting-home-hero".into())
        .scene_probe("meeting-home-hero")
        .relative()
        .flex()
        .flex_col()
        .items_center()
        .w_full()
        .max_w(px(680.))
        .mx_auto()
        .pt(px(10.))
        .pb(px(12.))
        .gap(px(16.))
        .child(
            div()
                .id("meeting-ribbon")
                .debug_selector(|| "meeting-ribbon".into())
                .scene_probe("meeting-ribbon")
                .w_full()
                .flex()
                .justify_center()
                .child(visuals::wave_ribbon(p, data.animate)),
        )
        .child(
            div()
                .text_size(px(35.))
                .line_height(px(40.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.ink))
                .child("New meeting"),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_center()
                .gap(px(9.))
                .child(
                    div()
                        .relative()
                        .child(source_btn)
                        .children(data.source_picker_open.then(|| source_menu(data, controls))),
                )
                .child(visuals::divider_v(20., p))
                .child(mic_btn)
                .child(visuals::divider_v(20., p))
                .child(link_btn),
        );

    if let Some(link_input) = link_field {
        hero = hero.child(
            div()
                .id("meeting-home-link-box")
                .debug_selector(|| "meeting-home-link-box".into())
                .scene_probe("meeting-home-link-box")
                .w_full()
                .max_w(px(460.))
                .p(px(10.))
                .rounded(px(12.))
                .border_1()
                .border_color(rgb(p.divider))
                .bg(rgb(p.sheet))
                .child(link_input),
        );
    }
    if let Some(extra) = &engineering
        && data.link_editor_open
    {
        hero = hero.child(controls.participation(extra.panel, data.connected && !data.busy));
    }
    hero = hero.child(div().pt(px(2.)).child(start_btn));
    if let Some(notice) = data.start_notice.or(data.notice) {
        hero = hero.child(
            div()
                .id("meeting-home-start-alert")
                .role(Role::Alert)
                .aria_label(notice.to_owned())
                .text_size(px(12.))
                .text_color(rgb(p.danger_ink))
                .child(notice.to_owned()),
        );
    }

    let source_hint = format!(
        "{}{}",
        match data.prefs.source {
            SourceKind::SystemAudio => "System audio (native macOS 14.2+)",
            SourceKind::MeetTab => "Meet tab audio (browser sharing)",
        },
        if data.prefs.include_mic {
            " and microphone"
        } else {
            " only"
        }
    );
    let hint_text =
        if data.readiness.trim().is_empty() || data.readiness.eq_ignore_ascii_case("ready") {
            source_hint
        } else {
            format!("{source_hint} · {}", data.readiness)
        };
    hero = hero
        .child(
            div()
                .text_size(px(14.))
                .line_height(px(21.))
                .text_color(rgb(p.tertiary_ink))
                .child(meeting_words(hint_text)),
        )
        .when_some(data.pref_notice, |b, notice| {
            b.child(caption(notice.to_owned(), p))
        });

    let recent_section = if let Some(extra) = engineering {
        hero = hero.child(extra.setup);
        super::engineering::history(
            extra.panel,
            extra.state,
            search_field,
            controls,
            extra.actions,
        )
    } else {
        let mut recent_section = div()
            .id("meeting-recent-section")
            .debug_selector(|| "meeting-recent-section".into())
            .scene_probe("meeting-recent-section")
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(824.))
            .mx_auto()
            .pt(px(28.))
            .pb(px(36.))
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .min_h(px(44.))
                    .child(
                        div()
                            .text_size(px(19.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.ink))
                            .child("Recent meetings"),
                    )
                    .child(row().gap(px(8.)).child(controls.button(
                        "recents-refresh",
                        "Load recents",
                        Action::ListRecent,
                        data.can_read(),
                        None,
                    ))),
            )
            .child(search_field)
            .when_some(data.read_issue, |b, issue| {
                b.child(
                    div()
                        .id("meeting-recents-alert")
                        .role(Role::Alert)
                        .text_size(px(12.))
                        .text_color(rgb(p.danger_ink))
                        .child(issue.to_owned()),
                )
            });

        if visible.is_empty() {
            recent_section = recent_section.child(
                div()
                    .py(px(20.))
                    .border_t_1()
                    .border_color(rgb(p.divider))
                    .child(caption(
                        if data.search_query.trim().is_empty() {
                            "No recent meetings loaded yet."
                        } else {
                            "No matching meetings."
                        },
                        p,
                    )),
            );
        } else {
            for (idx, item) in visible.into_iter().enumerate() {
                let meta = format!("{} · {}", item.status, item.updated_at);
                let row_tx = controls.tx.clone();
                let row_item = item.clone();
                let row_body = div()
                    .flex()
                    .items_center()
                    .gap(px(18.))
                    .w_full()
                    .child(visuals::level_meter(
                        "meeting-recent-meter",
                        11,
                        7 + idx,
                        Some(43.),
                        32.,
                        p,
                        false,
                        false,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(p.ink))
                                    .child(item.title.clone()),
                            )
                            .child(caption(meta, p)),
                    )
                    .child(
                        super::super::shell::mono()
                            .text_size(px(13.))
                            .text_color(rgb(p.secondary_ink))
                            .child(item.stamp()),
                    )
                    .child(super::super::icons::icon(
                        super::super::icons::Icon::ChevronRight,
                        16.,
                        p.secondary_ink,
                    ));
                recent_section = recent_section.child(
                    crate::gpui_view::action_button_with_body(
                        format!("meeting-recent-row-{}", view::safe_text(&item.meeting_id)),
                        row_body,
                        view::safe_text(&item.title),
                        None,
                        Rc::new(move || {
                            let _ = row_tx.try_send(super::super::Action::Meeting(
                                Action::OpenRecent(row_item.clone()),
                            ));
                        }),
                    )
                    .min_h(px(62.))
                    .px(px(6.))
                    .border_t_1()
                    .border_color(rgb(p.divider))
                    .hover(move |style| style.bg(rgb(p.hover))),
                );
            }
        }

        recent_section.into_any_element()
    };
    div()
        .relative()
        .flex()
        .flex_col()
        .w_full()
        .min_h(px(620.))
        .child(visuals::dot_sky(p))
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .w_full()
                .px(px(24.))
                .py(px(16.))
                .gap(px(16.))
                .child(hero)
                .child(recent_section),
        )
}

fn source_menu(data: &IdleData<'_>, controls: &Controls<'_>) -> gpui::Deferred {
    let p = controls.palette;
    let menu = div()
        .id("meeting-source-popover")
        .debug_selector(|| "meeting-source-popover".into())
        .scene_probe("meeting-source-popover")
        .absolute()
        .top(px(38.))
        .left_0()
        .flex()
        .flex_col()
        .w(px(206.))
        .p(px(6.))
        .gap(px(2.))
        .rounded(px(12.))
        .border_1()
        .border_color(rgb(p.divider))
        .bg(rgb(p.sheet))
        .occlude()
        .shadow(super::super::shell::lifted(p))
        .children(SourceKind::ALL.into_iter().map(|source| {
            let selected = data.prefs.source == source;
            let tx = controls.tx.clone();
            let ink = if selected { p.accent_graphic } else { p.ink };
            let body = div()
                .flex()
                .w_full()
                .items_center()
                .gap(px(12.))
                .child(super::super::icons::icon(
                    visuals::source_icon(source),
                    16.,
                    ink,
                ))
                .child(div().flex_1().child(source.label()))
                .when(selected, |item| {
                    item.child(super::super::icons::icon(
                        super::super::icons::Icon::Check,
                        15.,
                        p.accent_graphic,
                    ))
                });
            crate::gpui_view::action_button_with_body(
                match source {
                    SourceKind::SystemAudio => "meeting-pick-system",
                    SourceKind::MeetTab => "meeting-pick-tab",
                }
                .into(),
                body,
                source.label().into(),
                None,
                Rc::new(move || {
                    let _ = tx.try_send(super::super::Action::Meeting(Action::Source(source)));
                }),
            )
            .role(Role::MenuItem)
            .aria_selected(selected)
            .p(px(10.))
            .rounded(px(8.))
            .text_size(px(14.))
            .text_color(rgb(ink))
            .hover(move |style| style.bg(rgb(p.hover)))
        }));
    gpui::deferred(menu).with_priority(1)
}

pub(super) fn render_live_idle(data: &IdleData<'_>, controls: &Controls<'_>) -> Div {
    let p = controls.palette;
    let transcript_pane = div()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .min_h(px(46.))
                .border_b_1()
                .border_color(rgb(p.divider))
                .child(
                    div()
                        .text_size(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.ink))
                        .child("Transcript"),
                )
                .child(
                    row()
                        .gap(px(6.))
                        .child(controls.button(
                            "live-lang",
                            data.prefs.language.label(),
                            Action::OpenScreen(113),
                            true,
                            None,
                        ))
                        .child(controls.button(
                            "live-search",
                            "Search",
                            Action::ToggleTranscriptSearch,
                            true,
                            Some(data.transcript_search_open),
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .py(px(24.))
                .child(title("No active meeting"))
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(21.))
                        .text_color(rgb(p.secondary_ink))
                        .child(data.readiness.to_owned()),
                ),
        );
    let notes_pane = visuals::notes_card(p)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .min_h(px(58.))
                .border_b_1()
                .border_color(rgb(p.divider))
                .child(
                    div()
                        .text_size(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.ink))
                        .child("Live notes"),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .py(px(18.))
                .gap(px(10.))
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(21.))
                        .text_color(rgb(p.secondary_ink))
                        .child("Decisions, action items and open questions will appear here while a meeting is live."),
                ),
        )
        .child(ask_entry_bar("meeting-live-ask-bar", controls));

    div()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(1140.))
        .mx_auto()
        .px(px(24.))
        .py(px(24.))
        .gap(px(22.))
        .child(page_head(data.screen.label(), div(), p))
        .child(idle_controls_bar(
            data.prefs,
            false,
            "No active meeting",
            controls,
        ))
        .child(empty_two_col_grid(transcript_pane, notes_pane))
}

pub(super) fn render_paused_idle(data: &IdleData<'_>, controls: &Controls<'_>) -> Div {
    let p = controls.palette;
    let transcript_pane = div()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .min_h(px(46.))
                .border_b_1()
                .border_color(rgb(p.divider))
                .child(
                    div()
                        .text_size(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.ink))
                        .child("Transcript"),
                )
                .child(
                    row()
                        .gap(px(6.))
                        .child(controls.button(
                            "paused-lang",
                            data.prefs.language.label(),
                            Action::OpenScreen(113),
                            true,
                            None,
                        ))
                        .child(controls.button(
                            "paused-search",
                            "Search",
                            Action::ToggleTranscriptSearch,
                            true,
                            Some(data.transcript_search_open),
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .py(px(24.))
                .child(title("No active meeting to pause"))
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(21.))
                        .text_color(rgb(p.secondary_ink))
                        .child("Start a meeting from chat to pause or resume capture. Paused audio never enters the transcript, and Leave stays reachable in every active state."),
                ),
        );
    let notes_pane = visuals::notes_card(p)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .min_h(px(58.))
                .border_b_1()
                .border_color(rgb(p.divider))
                .child(
                    div()
                        .text_size(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.ink))
                        .child("Live notes"),
                )
                .child(caption("Paused", p)),
        )
        .child(
            div()
                .flex_1()
                .py(px(18.))
                .text_size(px(14.))
                .line_height(px(21.))
                .text_color(rgb(p.secondary_ink))
                .child("Prior decisions and action items stay visible while recording is paused."),
        )
        .child(ask_entry_bar("meeting-paused-ask-bar", controls));

    div()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(1140.))
        .mx_auto()
        .px(px(24.))
        .py(px(24.))
        .gap(px(22.))
        .child(page_head(data.screen.label(), div(), p))
        .child(idle_controls_bar(data.prefs, true, "Paused", controls))
        .child(empty_two_col_grid(transcript_pane, notes_pane))
}

pub(super) fn answer_excerpt(seg: &Segment, controls: &Controls<'_>) -> Div {
    let p = controls.palette;
    let safe = view::safe_text(&seg.id);
    let jump_tx = controls.tx.clone();
    let jump_id = seg.id.clone();
    div()
        .p(px(10.))
        .rounded(px(10.))
        .bg(rgb(p.recess))
        .border_1()
        .border_color(rgb(p.divider))
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(caption(seg.source_label(), p))
                .child(visuals::stamp_chip(
                    format!("meeting-ask-cite-{safe}"),
                    visuals::clock_label(seg.start_ms),
                    Rc::new(move || {
                        let _ = jump_tx.try_send(super::super::Action::Meeting(
                            Action::JumpToSegment(jump_id.clone()),
                        ));
                    }),
                    p,
                )),
        )
        .child(
            div()
                .text_size(px(14.))
                .line_height(px(20.))
                .text_color(rgb(p.ink))
                .child(meeting_words(seg.text.clone())),
        )
}

pub(super) fn render_ask_idle(data: &IdleData<'_>, ask_field: Div, controls: &Controls<'_>) -> Div {
    let p = controls.palette;
    let segments = data.recent_notes.map_or(&[][..], |n| n.segments.as_slice());
    let matches = visuals::match_evidence(segments, data.ask_query);

    let mut transcript_col = div().child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .min_h(px(46.))
            .border_b_1()
            .border_color(rgb(p.divider))
            .child(
                div()
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.ink))
                    .child("Transcript"),
            )
            .child(caption(format!("{} lines", segments.len()), p)),
    );
    if segments.is_empty() {
        transcript_col = transcript_col.child(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .py(px(24.))
                .child(title("No transcript evidence yet"))
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(21.))
                        .text_color(rgb(p.secondary_ink))
                        .child("Open a recent meeting or start one from chat to search grounded transcript and Meet chat evidence."),
                ),
        );
    } else {
        for seg in segments {
            let matched = matches.iter().any(|m| m.id == seg.id);
            transcript_col = transcript_col.child(render_segment_row(
                seg,
                matched,
                data.bookmarks.contains(&seg.id),
                controls.tx,
                p,
            ));
        }
    }

    let mut notes_body = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(180.))
        .py(px(14.))
        .gap(px(10.))
        .child(caption(
            "Read-only grounded search cites transcript and Meet chat timestamps. Tools that modify work are disabled here.",
            p,
        ));
    if let Some(notice) = data.ask_notice {
        notes_body = notes_body.child(
            div()
                .id("meeting-ask-notice")
                .role(Role::Status)
                .p(px(10.))
                .rounded(px(10.))
                .bg(rgb(p.recess))
                .border_1()
                .border_color(rgb(p.divider))
                .text_size(px(13.))
                .line_height(px(19.))
                .text_color(rgb(p.secondary_ink))
                .child(notice.to_owned()),
        );
    }
    if !matches.is_empty() {
        for seg in matches {
            notes_body = notes_body.child(answer_excerpt(seg, controls));
        }
    } else if let Some(notes) = data.recent_notes {
        for (idx, item) in notes
            .findings
            .iter()
            .chain(notes.proposals.iter())
            .enumerate()
        {
            notes_body = notes_body.child(render_note_card(idx, item, segments, controls.tx, p));
        }
    } else {
        notes_body = notes_body.child(caption(
            "Missing evidence is reported instead of guessed.",
            p,
        ));
    }

    let ask_bar = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .mt(px(8.))
        .pl(px(12.))
        .pr(px(8.))
        .py(px(6.))
        .min_h(px(54.))
        .rounded(px(16.))
        .border_1()
        .border_color(rgb(p.divider))
        .bg(rgb(p.recess))
        .child(div().flex_1().min_w_0().child(ask_field))
        .child(
            controls
                .button("ask-send", "Ask", Action::SubmitAsk, true, Some(true))
                .rounded_full()
                .px(px(12.))
                .min_h(px(34.)),
        );

    let notes_pane = visuals::notes_card(p)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .min_h(px(58.))
                .border_b_1()
                .border_color(rgb(p.divider))
                .child(
                    div()
                        .text_size(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.ink))
                        .child("Live notes"),
                )
                .child(
                    controls
                        .button(
                            "ask-back-notes",
                            "Live notes",
                            Action::OpenScreen(24),
                            true,
                            None,
                        )
                        .rounded(px(8.)),
                ),
        )
        .child(notes_body)
        .child(ask_bar);

    div()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(1140.))
        .mx_auto()
        .px(px(24.))
        .py(px(24.))
        .gap(px(22.))
        .child(page_head(data.screen.label(), div(), p))
        .child(idle_controls_bar(
            data.prefs,
            false,
            if segments.is_empty() {
                "No transcript loaded"
            } else {
                "Reviewing loaded transcript"
            },
            controls,
        ))
        .child(empty_two_col_grid(transcript_col, notes_pane))
}

pub(super) fn render_recap_idle(
    data: &IdleData<'_>,
    rename_field: Option<Div>,
    search_field: Option<Div>,
    notes_scroll: &ScrollHandle,
    controls: &Controls<'_>,
    review: Option<Stateful<Div>>,
) -> Div {
    let p = controls.palette;
    let Some(item) = data.selected_recent else {
        let quiet = div()
            .id("meeting-recap-quiet")
            .scene_probe("meeting-recap-quiet")
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(18.))
            .py(px(72.))
            .px(px(24.))
            .child(super::super::icons::icon(
                super::super::icons::Icon::Lines,
                40.,
                p.accent_graphic,
            ))
            .child(
                div()
                    .text_size(px(26.))
                    .line_height(px(32.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.ink))
                    .child("No finalized recap loaded"),
            )
            .child(caption(
                "Summary, decisions, actions, plan and transcript appear here after a meeting is recorded or opened from Recent meetings.",
                p,
            ))
            .child(
                row()
                    .gap(px(8.))
                    .child(controls.button(
                        "recap-open-home",
                        "Meeting home",
                        Action::OpenScreen(23),
                        true,
                        Some(true),
                    ))
                    .child(controls.button(
                        "recap-load-recents",
                        "Load recents",
                        Action::ListRecent,
                        data.can_read(),
                        None,
                    )),
            );
        return div()
            .flex()
            .flex_col()
            .w(gpui::relative(0.9))
            .max_w(px(1140.))
            .mx_auto()
            .px(px(24.))
            .py(px(24.))
            .gap(px(22.))
            .child(page_head(data.screen.label(), div(), p))
            .child(quiet);
    };

    let has_notes = data.recent_notes.is_some();
    let head = titled_head(
        item.title.clone(),
        Some(rename_pencil(data.rename_open, p, controls.tx)),
        row()
            .gap(px(8.))
            .children(review)
            .child(controls.button(
                "recap-export",
                "Export",
                Action::ToggleExportMenu,
                has_notes,
                Some(data.export_menu_open),
            ))
            .child(controls.button(
                "copy-summary",
                "Copy summary",
                Action::CopySummary,
                has_notes,
                Some(has_notes),
            )),
        p,
    );

    let status_lower = item.status.to_ascii_lowercase();
    let interrupted = status_lower.contains("interrupt")
        || status_lower.contains("fail")
        || status_lower.contains("disconnect")
        || status_lower.contains("denied");
    let status_badge = if interrupted {
        div()
            .id("meeting-recap-interrupted")
            .scene_probe("meeting-recap-interrupted")
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(p.warning_ink))
            .child(if data.recent_notes.is_some_and(Notes::has_recap_content) {
                "Interrupted · partial notes saved"
            } else {
                "Interrupted"
            })
    } else if data.read_issue.is_some() || !has_notes {
        div()
            .id("meeting-recap-pending")
            .text_color(rgb(p.secondary_ink))
            .child(if data.read_issue.is_some() {
                "Notes unavailable"
            } else {
                "Checking notes…"
            })
    } else {
        div()
            .id("meeting-recap-saved")
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(p.success_ink))
            .child(super::super::icons::icon(
                super::super::icons::Icon::Check,
                14.,
                p.success_graphic,
            ))
            .child("Saved")
    };

    let meta = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(14.))
        .pb(px(18.))
        .border_b_1()
        .border_color(rgb(p.divider))
        .child(caption(item.updated_at.clone(), p))
        .child(meta_dot(p))
        .child(caption(item.status.clone(), p))
        .child(meta_dot(p))
        .child(
            super::super::shell::mono()
                .text_size(px(12.))
                .text_color(rgb(p.secondary_ink))
                .child(item.stamp()),
        )
        .child(status_badge)
        .when_some(data.copy_notice, |b, msg| {
            b.child(caption(msg.to_owned(), p))
        })
        .when_some(data.notice, |b, msg| b.child(caption(msg.to_owned(), p)))
        .when_some(data.read_issue, |b, msg| {
            b.child(
                div()
                    .id("meeting-recap-alert")
                    .role(Role::Alert)
                    .text_size(px(12.))
                    .text_color(rgb(p.danger_ink))
                    .child(msg.to_owned()),
            )
        });

    let export_bar = (data.export_menu_open && has_notes).then(|| {
        div()
            .id("meeting-export-menu")
            .debug_selector(|| "meeting-export-menu".into())
            .scene_probe("meeting-export-menu")
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .px(px(14.))
            .py(px(10.))
            .rounded(px(12.))
            .border_1()
            .border_color(rgb(p.divider))
            .bg(rgb(p.sheet))
            .child(caption("EXPORT RECAP", p))
            .child(controls.button(
                "export-summary-md",
                "Summary and next steps",
                Action::CopySummary,
                true,
                None,
            ))
            .child(controls.button(
                "export-transcript-txt",
                "Full transcript",
                Action::CopyTranscript,
                true,
                None,
            ))
    });

    let mut summary_col = div()
        .id("meeting-recap-summary")
        .debug_selector(|| "meeting-recap-summary".into())
        .scene_probe("meeting-recap-summary")
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(320.))
        .gap(px(18.))
        .map(|mut el| {
            el.style().flex_grow = Some(1.43);
            el
        });
    if let Some(rename) = rename_field {
        let enabled = data.connected && data.has_directory && !data.busy;
        let rename_row = div()
            .flex()
            .flex_wrap()
            .items_end()
            .gap(px(8.))
            .child(div().flex_1().min_w(px(200.)).child(rename))
            .child(controls.button(
                "recap-rename",
                "Rename",
                Action::RenameRecent(item.meeting_id.clone()),
                enabled,
                None,
            ));
        summary_col = summary_col.child(rename_editor(
            rename_row,
            item.meeting_id.clone(),
            enabled,
            controls.tx,
        ));
    }

    let segments = data.recent_notes.map_or(&[][..], |n| n.segments.as_slice());

    if let Some(notes) = data.recent_notes {
        summary_col = summary_col.child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.ink))
                        .child("Summary"),
                )
                .child(
                    div()
                        .text_size(px(16.))
                        .line_height(px(25.))
                        .text_color(rgb(p.ink))
                        .child(
                            notes
                                .summary
                                .clone()
                                .unwrap_or_else(|| "No summary reported.".into()),
                        ),
                ),
        );
        let decisions: Vec<_> = notes
            .findings
            .iter()
            .filter(|entry| !entry.is_question())
            .collect();
        let questions: Vec<_> = notes
            .findings
            .iter()
            .filter(|entry| entry.is_question())
            .collect();
        let mut card_index = 0usize;
        for (sec_id, heading, items) in [
            ("meeting-recap-decisions", "Decisions", decisions),
            (
                "meeting-recap-actions",
                "Next steps",
                notes.proposals.iter().collect::<Vec<_>>(),
            ),
            ("meeting-recap-open-questions", "Open questions", questions),
        ] {
            let mut section = div()
                .id(sec_id)
                .debug_selector(move || sec_id.into())
                .scene_probe(sec_id)
                .flex()
                .flex_col()
                .gap(px(10.))
                .pt(px(16.))
                .border_t_1()
                .border_color(rgb(p.divider))
                .child(
                    div()
                        .text_size(px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.ink))
                        .child(heading),
                );
            if items.is_empty() {
                section = section.child(caption("None reported.", p));
            } else {
                for entry in items {
                    section = section.child(render_note_card(
                        card_index,
                        entry,
                        segments,
                        controls.tx,
                        p,
                    ));
                    card_index += 1;
                }
            }
            summary_col = summary_col.child(section);
        }
        if let Some(plan) = &notes.plan {
            summary_col = summary_col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .pt(px(16.))
                    .border_t_1()
                    .border_color(rgb(p.divider))
                    .child(visuals::section_kicker("PLAN", p))
                    .child(
                        div()
                            .text_size(px(15.))
                            .line_height(px(22.))
                            .text_color(rgb(p.ink))
                            .child(plan.clone()),
                    ),
            );
        }
    } else {
        summary_col = summary_col.child(caption("Loading recap notes…", p));
    }

    let tab_tx_t = controls.tx.clone();
    let tab_tx_b = controls.tx.clone();
    let filtered_segments: Vec<&Segment> = segments
        .iter()
        .filter(|seg| {
            let ok_mark =
                data.recap_tab == RecapTab::Transcript || data.bookmarks.contains(&seg.id);
            ok_mark && seg.matches(data.transcript_query)
        })
        .collect();

    let mut right_card = visuals::notes_card(p)
        .id("meeting-notes-pane")
        .debug_selector(|| "meeting-notes-pane".into())
        .scene_probe("meeting-notes-pane")
        .flex_1()
        .min_w(px(355.))
        .max_w_full()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .min_h(px(58.))
                .border_b_1()
                .border_color(rgb(p.divider))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(18.))
                        .child(visuals::underline_tab(
                            "meeting-recap-tab-transcript",
                            "Transcript",
                            data.recap_tab == RecapTab::Transcript,
                            Rc::new(move || {
                                let _ = tab_tx_t.try_send(super::super::Action::Meeting(
                                    Action::RecapTab(RecapTab::Transcript),
                                ));
                            }),
                            p,
                        ))
                        .child(visuals::underline_tab(
                            "meeting-recap-tab-bookmarks",
                            "Bookmarks",
                            data.recap_tab == RecapTab::Bookmarks,
                            Rc::new(move || {
                                let _ = tab_tx_b.try_send(super::super::Action::Meeting(
                                    Action::RecapTab(RecapTab::Bookmarks),
                                ));
                            }),
                            p,
                        )),
                )
                .child(controls.button(
                    "transcript-search-toggle",
                    "Search",
                    Action::ToggleTranscriptSearch,
                    true,
                    Some(data.transcript_search_open),
                )),
        );
    if let Some(search) = search_field {
        right_card = right_card.child(div().pt(px(10.)).child(search));
    }
    if filtered_segments.is_empty() {
        right_card = right_card.child(div().py(px(20.)).child(caption(
            if data.recap_tab == RecapTab::Bookmarks {
                "No bookmarked lines yet."
            } else if !data.transcript_query.trim().is_empty() {
                "No matching lines."
            } else if data.read_issue.is_some() || !has_notes {
                "Transcript unavailable. Refresh to check for saved speech."
            } else if data.recent_notes.is_some_and(Notes::has_recap_content) {
                "No speech detected — saved notes are preserved."
            } else {
                "No speech detected."
            },
            p,
        )));
    } else {
        let mut list = div().flex().flex_col().gap(px(8.)).pt(px(12.));
        for seg in filtered_segments {
            list = list.child(render_segment_row(
                seg,
                data.selected_segment == Some(seg.id.as_str()),
                data.bookmarks.contains(&seg.id),
                controls.tx,
                p,
            ));
        }
        right_card = right_card.child(super::reading_region(
            list.id("meeting-recap-transcript-scroll")
                .max_h(px(480.))
                .overflow_y_scroll(),
            notes_scroll,
            "Recap transcript, read only",
            p,
        ));
    }
    right_card = right_card.child(ask_entry_bar("meeting-recap-ask-bar", controls));

    div()
        .flex()
        .flex_col()
        .w(gpui::relative(0.9))
        .max_w(px(1140.))
        .mx_auto()
        .px(px(24.))
        .py(px(24.))
        .gap(px(20.))
        .child(head)
        .child(meta)
        .children(export_bar)
        .child(
            div()
                .id("meeting-recap-grid")
                .debug_selector(|| "meeting-recap-grid".into())
                .scene_probe("meeting-recap-grid")
                .flex()
                .flex_wrap()
                .items_start()
                .w_full()
                .gap(px(46.))
                .child(summary_col)
                .child(right_card),
        )
}

pub(super) fn render_disconnected_idle(controls: &Controls<'_>) -> Div {
    let p = controls.palette;
    div()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(1140.))
        .mx_auto()
        .px(px(24.))
        .py(px(24.))
        .gap(px(22.))
        .child(page_head(
            "Disconnected audio",
            row().child(controls.button(
                "recovery-open-sources",
                "Audio sources",
                Action::OpenScreen(42),
                true,
                None,
            )),
            p,
        ))
        .child(
            visuals::controls_card(p, false, true)
                .child(
                    div()
                        .size(px(9.))
                        .rounded_full()
                        .bg(rgb(p.warning_graphic)),
                )
                .child(title("No active meeting"))
                .child(caption(
                    "Recovery controls appear here when an audio source disconnects mid-meeting. Prior transcript evidence is preserved and Retry reconnects the same meeting.",
                    p,
                )),
        )
}

pub(super) fn render_empty_idle(data: &IdleData<'_>, controls: &Controls<'_>) -> Div {
    let p = controls.palette;
    let entries = data
        .recent_notes
        .map_or(&[][..], |notes| notes.segments.as_slice());
    let speech = entries.iter().any(Segment::speech);
    let unavailable =
        data.read_issue.is_some() || data.selected_recent.is_some() && data.recent_notes.is_none();
    let band_kicker = data.selected_recent.map_or_else(
        || "MEETING HISTORY".to_owned(),
        |recent| format!("MEETING ENDED · {}", recent.stamp()),
    );
    let capture_meta = data.selected_recent.map_or_else(
        || "No recording selected".to_owned(),
        |recent| format!("{} · {}", recent.title, recent.status),
    );
    let retained = data
        .recent_notes
        .filter(|notes| notes.has_recap_content())
        .map(|notes| {
            let mut box_div = div()
                .id("meeting-empty-retained-notes")
                .debug_selector(|| "meeting-empty-retained-notes".into())
                .scene_probe("meeting-empty-retained-notes")
                .flex()
                .flex_col()
                .w_full()
                .gap(px(8.))
                .p(px(16.))
                .rounded(px(14.))
                .border_1()
                .border_color(rgb(p.divider))
                .bg(rgb(p.recess))
                .child(visuals::section_kicker("RETAINED NOTES", p));
            if let Some(summary) = notes.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                box_div = box_div.child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(21.))
                        .text_color(rgb(p.ink))
                        .child(meeting_words(summary.to_owned())),
                );
            }
            if let Some(plan) = notes.plan.as_deref().filter(|s| !s.trim().is_empty()) {
                box_div = box_div
                    .child(visuals::section_kicker("PLAN", p))
                    .child(plan.to_owned());
            }
            for (index, item) in notes.findings.iter().chain(&notes.proposals).enumerate() {
                box_div = box_div.child(render_note_card(index, item, entries, controls.tx, p));
            }
            for segment in entries {
                box_div = box_div
                    .child(caption(
                        format!("{} · {}", segment.source_label(), segment.stamp()),
                        p,
                    ))
                    .child(meeting_words(segment.text.clone()));
            }
            box_div
        });

    div()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(824.))
        .mx_auto()
        .px(px(24.))
        .py(px(24.))
        .gap(px(16.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    visuals::section_kicker("AUDIO & ACCESS", p).text_color(rgb(p.accent_graphic)),
                )
                .child(
                    div()
                        .text_size(px(30.))
                        .line_height(px(36.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.ink))
                        .child(data.screen.label()),
                ),
        )
        .child(
            crate::gpui_host::atelier::empty::scenery_frame(
                div()
                    .id("meeting-empty-band")
                    .debug_selector(|| "meeting-empty-band".into())
                    .scene_probe("meeting-empty-band"),
                776.,
                p,
            )
            .flex()
            .flex_col()
            .items_start()
            .justify_center()
            .min_h(px(154.))
            .gap(px(10.))
            .p(px(24.))
            .rounded(px(18.))
            .child(visuals::section_kicker(band_kicker, p).text_color(rgb(p.accent_graphic)))
            .child(
                div()
                    .text_size(px(30.))
                    .line_height(px(35.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.ink))
                    .child(if speech {
                        "Speech captured"
                    } else if unavailable {
                        "Transcript unavailable"
                    } else {
                        "No speech detected"
                    }),
            )
            .child(
                div()
                    .id("meeting-empty-capture-meta")
                    .debug_selector(|| "meeting-empty-capture-meta".into())
                    .scene_probe("meeting-empty-capture-meta")
                    .child(caption(capture_meta, p)),
            ),
        )
        .child(
            div()
                .text_size(px(14.))
                .line_height(px(22.))
                .text_color(rgb(p.secondary_ink))
                .child(if !entries.is_empty() {
                    "Recorded entries are preserved below."
                } else if unavailable {
                    "Refresh the meeting to check for saved speech."
                } else {
                    "No transcript was created. Check the audio source before the next call."
                }),
        )
        .children(retained)
        .when(!entries.is_empty(), |body| {
            body.child(controls.button(
                "empty-transcript",
                "Open transcript",
                Action::Transcript,
                true,
                None,
            ))
        })
        .child(
            row()
                .gap(px(10.))
                .child(
                    controls
                        .button(
                            "empty-new",
                            "New meeting",
                            Action::OpenScreen(23),
                            true,
                            Some(true),
                        )
                        .min_h(px(39.))
                        .px(px(16.))
                        .rounded(px(10.)),
                )
                .child(
                    controls
                        .button(
                            "empty-sources",
                            "Audio sources",
                            Action::OpenScreen(42),
                            true,
                            None,
                        )
                        .min_h(px(39.))
                        .px(px(16.))
                        .rounded(px(10.)),
                ),
        )
}

#[cfg(test)]
mod rename_tests {
    use super::*;

    struct Editor(Sender<super::super::super::Action>, gpui::FocusHandle);

    impl gpui::Render for Editor {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let palette = crate::presentation::shell_palette("dark", true);
            div()
                .child(rename_pencil(false, palette, &self.0))
                .child(rename_editor(
                    div().child(
                        div()
                            .id("name")
                            .track_focus(&self.1)
                            .child("Release planning"),
                    ),
                    "meeting-1".into(),
                    true,
                    &self.0,
                ))
        }
    }

    #[gpui::test]
    fn the_pencil_opens_rename_enter_saves_and_escape_changes_nothing(
        cx: &mut gpui::TestAppContext,
    ) {
        let (tx, rx) = async_channel::unbounded();
        let (view, cx) = cx.add_window_view(move |_, cx| Editor(tx, cx.focus_handle()));
        cx.run_until_parked();
        let pencil = cx.debug_bounds("meeting-recap-pencil").unwrap();
        cx.simulate_click(pencil.center(), gpui::Modifiers::none());
        assert!(matches!(
            rx.try_recv(),
            Ok(super::super::super::Action::Meeting(Action::RenameEditor(
                true
            )))
        ));
        cx.update(|window, cx| {
            let handle = view.read(cx).1.clone();
            window.focus(&handle, cx);
        });
        cx.simulate_keystrokes("enter");
        assert!(matches!(
            rx.try_recv(),
            Ok(super::super::super::Action::Meeting(Action::RenameRecent(id))) if id == "meeting-1"
        ));
        cx.simulate_keystrokes("escape");
        assert!(matches!(
            rx.try_recv(),
            Ok(super::super::super::Action::Meeting(Action::RenameEditor(
                false
            )))
        ));
        assert!(rx.is_empty());
    }
}

#[cfg(test)]
mod spoken_tests {
    use super::*;
    use crate::gpui_view::spoken_log;

    #[test]
    fn meeting_text_is_heard_as_shown() {
        spoken_log::take();
        let _line = meeting_words("We decided to ship on Friday".into());
        let _translation = meeting_words("สวัสดี".into());
        assert_eq!(
            spoken_log::names(),
            ["We decided to ship on Friday", "สวัสดี"]
        );
    }
}
