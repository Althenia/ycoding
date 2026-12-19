use super::{Action, Controls, RecapTab, Screen, caption, row, title, visuals};
use crate::{
    gpui_view::SceneProbe,
    meeting::{Notes, Preferences, Recent, Segment, SourceKind},
    presentation::ShellPalette,
    view,
};
use gpui::{Div, FontWeight, Role, ScrollHandle, Stateful, div, prelude::*, px, rgb};
use std::{collections::HashSet, rc::Rc};

pub(super) struct IdleData<'a> {
    pub screen: Screen,
    pub prefs: &'a Preferences,
    pub pref_notice: Option<&'a str>,
    pub readiness: &'a str,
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
    pub recap_tab: RecapTab,
    pub source_picker_open: bool,
    pub transcript_search_open: bool,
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

pub(super) fn render_subnav(screen: Screen, controls: &Controls<'_>) -> Stateful<Div> {
    let p = controls.palette;
    let items = [
        (23, "jump-home", "Home", Screen::Home),
        (24, "jump-live", "Transcript", Screen::Live),
        (25, "jump-paused", "Pause & resume", Screen::Paused),
        (26, "jump-ask", "Ask", Screen::Ask),
        (27, "jump-recap", "Recap", Screen::Recap),
        (42, "jump-sources", "Sources", Screen::Sources),
        (47, "jump-disconnected", "Recovery", Screen::Disconnected),
        (113, "jump-translation", "Translation", Screen::Translation),
        (114, "jump-empty", "No speech", Screen::Empty),
    ];
    div()
        .id("meeting-subnav")
        .debug_selector(|| "meeting-subnav".into())
        .scene_probe("meeting-subnav")
        .flex()
        .flex_none()
        .flex_wrap()
        .items_center()
        .gap(px(4.))
        .p(px(4.))
        .rounded(px(12.))
        .border_1()
        .border_color(rgb(p.divider))
        .bg(rgb(p.recess))
        .children(items.into_iter().map(|(id, btn_id, label, target)| {
            controls
                .button(
                    btn_id,
                    label,
                    Action::OpenScreen(id),
                    true,
                    Some(screen == target),
                )
                .rounded(px(8.))
                .px(px(10.))
                .min_h(px(30.))
        }))
}

pub(super) fn render_segment_row(
    segment: &Segment,
    is_selected: bool,
    is_bookmarked: bool,
    tx: &async_channel::Sender<super::super::Action>,
    p: ShellPalette,
) -> Div {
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
    div()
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
                        .child(segment.text.clone()),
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
            let stamp = segments
                .iter()
                .find(|s| &s.id == seg_id)
                .map_or_else(|| safe.clone(), |s| visuals::clock_label(s.start_ms));
            let jump_tx = tx.clone();
            let jump_id = seg_id.clone();
            visuals::stamp_chip(
                format!("meeting-jump-seg-{safe}"),
                stamp,
                Rc::new(move || {
                    let _ = jump_tx.try_send(super::super::Action::Meeting(Action::JumpToSegment(
                        jump_id.clone(),
                    )));
                }),
                p,
            )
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
                .child(item.text.clone()),
        )
}

fn page_head(heading: impl Into<gpui::SharedString>, right: Div, p: ShellPalette) -> Stateful<Div> {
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
                .text_size(px(24.))
                .line_height(px(30.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.ink))
                .child(heading.into()),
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
        .child(
            div()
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
                .child(caption(status_word, p)),
        )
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
                .child(controls.button(
                    if paused { "idle-resume" } else { "idle-pause" },
                    if paused { "Resume" } else { "Pause" },
                    Action::OpenScreen(if paused { 24 } else { 25 }),
                    false,
                    None,
                ))
                .child(controls.button("idle-stop", "Stop", Action::Close, false, None)),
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

pub(super) fn render_home(data: &IdleData<'_>, search_field: Div, controls: &Controls<'_>) -> Div {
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
        .pt(px(8.))
        .pb(px(16.))
        .gap(px(14.))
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
                .text_size(px(34.))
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
                .gap(px(10.))
                .child(source_btn)
                .child(visuals::divider_v(20., p))
                .child(mic_btn)
                .child(visuals::divider_v(20., p))
                .child(controls.button(
                    "idle-open-sources",
                    "Audio sources",
                    Action::OpenScreen(42),
                    true,
                    None,
                ))
                .child(visuals::divider_v(20., p))
                .child(controls.button(
                    "idle-open-translation",
                    "Translation",
                    Action::OpenScreen(113),
                    true,
                    None,
                )),
        );

    if data.source_picker_open {
        let picker = div()
            .id("meeting-source-popover")
            .debug_selector(|| "meeting-source-popover".into())
            .scene_probe("meeting-source-popover")
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(420.))
            .p(px(8.))
            .gap(px(6.))
            .rounded(px(14.))
            .border_1()
            .border_color(rgb(p.divider))
            .bg(rgb(p.sheet))
            .shadow(super::super::shell::lifted(p))
            .children(SourceKind::ALL.into_iter().map(|source| {
                let selected = data.prefs.source == source;
                let tx = controls.tx.clone();
                div()
                    .id(match source {
                        SourceKind::SystemAudio => "meeting-pick-system",
                        SourceKind::MeetTab => "meeting-pick-tab",
                    })
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .p(px(10.))
                    .rounded(px(10.))
                    .cursor_pointer()
                    .bg(if selected {
                        super::super::shell::alpha(p.accent_graphic, 0.12)
                    } else {
                        super::super::shell::alpha(p.sheet, 0.)
                    })
                    .border_1()
                    .border_color(if selected {
                        super::super::shell::alpha(p.accent_graphic, 0.45)
                    } else {
                        super::super::shell::alpha(p.divider, 0.)
                    })
                    .hover(move |s| s.bg(rgb(p.hover)))
                    .child(super::super::icons::icon(
                        visuals::source_icon(source),
                        16.,
                        if selected {
                            p.accent_graphic
                        } else {
                            p.secondary_ink
                        },
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(if selected {
                                        p.accent_graphic
                                    } else {
                                        p.ink
                                    }))
                                    .child(source.label()),
                            )
                            .child(caption(source.detail(), p)),
                    )
                    .on_click(move |_, _, _| {
                        let _ = tx.try_send(super::super::Action::Meeting(Action::Source(source)));
                    })
            }));
        hero = hero.child(picker);
    }

    hero = hero
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .px(px(18.))
                .py(px(10.))
                .rounded(px(14.))
                .border_1()
                .border_color(rgb(p.divider))
                .bg(rgb(p.sheet))
                .text_size(px(14.))
                .text_color(rgb(p.ink))
                .child(data.readiness.to_owned()),
        )
        .child(caption(
            format!(
                "Defaults: {} · {} · {} · {} · A Meet link alone does not prove capture started.",
                data.prefs.source.label(),
                if data.prefs.include_mic {
                    "Mic on"
                } else {
                    "Mic off"
                },
                data.prefs.language.label(),
                if data.prefs.follow_live {
                    "Follow live"
                } else {
                    "Hold scroll"
                }
            ),
            p,
        ))
        .when_some(data.pref_notice, |b, notice| {
            b.child(caption(notice.to_owned(), p))
        });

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
            let open_id = format!("recent-open-{}", view::safe_text(&item.meeting_id));
            let row_tx = controls.tx.clone();
            let row_item = item.clone();
            recent_section = recent_section.child(
                div()
                    .id(format!(
                        "meeting-recent-row-{}",
                        view::safe_text(&item.meeting_id)
                    ))
                    .flex()
                    .items_center()
                    .gap(px(18.))
                    .min_h(px(62.))
                    .px(px(6.))
                    .border_t_1()
                    .border_color(rgb(p.divider))
                    .hover(move |style| style.bg(rgb(p.hover)))
                    .cursor_pointer()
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
                    .child(controls.button(
                        &open_id,
                        "Open",
                        Action::OpenRecent(item.clone()),
                        data.can_read(),
                        None,
                    ))
                    .on_click(move |_, _, _| {
                        let _ = row_tx.try_send(super::super::Action::Meeting(Action::OpenRecent(
                            row_item.clone(),
                        )));
                    }),
            );
        }
    }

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
                .child(render_subnav(data.screen, controls))
                .child(hero)
                .child(recent_section),
        )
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
                        .text_size(px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.ink))
                        .child("Transcript"),
                )
                .child(caption(data.prefs.language.label(), p)),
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
                        .text_size(px(18.))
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
        );

    div()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(1140.))
        .mx_auto()
        .px(px(24.))
        .py(px(24.))
        .gap(px(22.))
        .child(render_subnav(data.screen, controls))
        .child(page_head(
            "Live transcript",
            row().gap(px(8.)).child(controls.button(
                "live-open-sources",
                "Audio sources",
                Action::OpenScreen(42),
                true,
                None,
            )),
            p,
        ))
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
                        .text_size(px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.ink))
                        .child("Transcript"),
                )
                .child(caption(data.prefs.language.label(), p)),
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
                        .text_size(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.ink))
                        .child("Live notes"),
                )
                .child(caption("Paused", p)),
        )
        .child(
            div()
                .py(px(18.))
                .text_size(px(14.))
                .line_height(px(21.))
                .text_color(rgb(p.secondary_ink))
                .child("Prior decisions and action items stay visible while recording is paused."),
        );

    div()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(1140.))
        .mx_auto()
        .px(px(24.))
        .py(px(24.))
        .gap(px(22.))
        .child(render_subnav(data.screen, controls))
        .child(page_head(
            "Pause & resume",
            row()
                .gap(px(8.))
                .child(controls.button(
                    "paused-open-home",
                    "Meeting home",
                    Action::OpenScreen(23),
                    true,
                    None,
                ))
                .child(controls.button(
                    "paused-open-sources",
                    "Audio sources",
                    Action::OpenScreen(42),
                    true,
                    None,
                )),
            p,
        ))
        .child(idle_controls_bar(
            data.prefs,
            true,
            "Paused · no active meeting",
            controls,
        ))
        .child(empty_two_col_grid(transcript_pane, notes_pane))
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
        for seg in &matches {
            let safe = view::safe_text(&seg.id);
            let jump_tx = controls.tx.clone();
            let jump_id = seg.id.clone();
            notes_body = notes_body.child(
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
                            .child(seg.text.clone()),
                    ),
            );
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
        .items_end()
        .gap(px(8.))
        .pt(px(8.))
        .child(div().flex_1().min_w_0().child(ask_field))
        .child(controls.button("ask-send", "Search", Action::SubmitAsk, true, None));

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
                        .text_size(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.ink))
                        .child("Questions · Read-only"),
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
        .child(render_subnav(data.screen, controls))
        .child(page_head(
            "Ask about meeting",
            row()
                .gap(px(8.))
                .child(controls.button(
                    "ask-open-home",
                    "Meeting home",
                    Action::OpenScreen(23),
                    true,
                    None,
                ))
                .child(controls.button(
                    "ask-open-recap",
                    "Recap",
                    Action::OpenScreen(27),
                    true,
                    None,
                )),
            p,
        ))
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
            .gap(px(14.))
            .py(px(56.))
            .px(px(24.))
            .rounded(px(18.))
            .border_1()
            .border_color(rgb(p.divider))
            .bg(rgb(p.sheet))
            .child(super::super::icons::icon(
                super::super::icons::Icon::Lines,
                36.,
                p.accent_graphic,
            ))
            .child(title("No finalized recap loaded"))
            .child(caption(
                "Summary, decisions, actions, plan and transcript appear here after a meeting is recorded or opened from Recent meetings.",
                p,
            ))
            .child(
                row()
                    .gap(px(8.))
                    .child(controls.button(
                        "recap-load-recents",
                        "Load recents",
                        Action::ListRecent,
                        data.can_read(),
                        None,
                    ))
                    .child(controls.button(
                        "recap-open-home",
                        "Meeting home",
                        Action::OpenScreen(23),
                        true,
                        None,
                    ))
                    .child(controls.button(
                        "recap-open-sources",
                        "Audio sources",
                        Action::OpenScreen(42),
                        true,
                        None,
                    )),
            );
        return div()
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(1140.))
            .mx_auto()
            .px(px(24.))
            .py(px(24.))
            .gap(px(22.))
            .child(render_subnav(data.screen, controls))
            .child(page_head("Recap & actions", div(), p))
            .child(quiet);
    };

    let has_notes = data.recent_notes.is_some();
    let head = page_head(
        item.title.clone(),
        row()
            .gap(px(8.))
            .child(controls.button(
                "copy-transcript",
                "Copy transcript",
                Action::CopyTranscript,
                has_notes,
                None,
            ))
            .child(controls.button(
                "copy-summary",
                "Copy summary",
                Action::CopySummary,
                has_notes,
                Some(has_notes),
            ))
            .child(controls.button(
                "recap-open-home",
                "Meeting home",
                Action::OpenScreen(23),
                true,
                None,
            )),
        p,
    );

    let meta = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(14.))
        .pb(px(18.))
        .border_b_1()
        .border_color(rgb(p.divider))
        .child(caption(item.updated_at.clone(), p))
        .child(caption(item.status.clone(), p))
        .child(
            super::super::shell::mono()
                .text_size(px(12.))
                .text_color(rgb(p.secondary_ink))
                .child(item.stamp()),
        )
        .child(
            div()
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
                .child("Saved"),
        )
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

    let mut summary_col = div()
        .id("meeting-recap-summary")
        .debug_selector(|| "meeting-recap-summary".into())
        .scene_probe("meeting-recap-summary")
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(320.))
        .gap(px(18.));
    if let Some(rename) = rename_field {
        summary_col = summary_col.child(
            div()
                .flex()
                .flex_wrap()
                .items_end()
                .gap(px(8.))
                .child(div().flex_1().min_w(px(200.)).child(rename))
                .child(controls.button(
                    "recap-rename",
                    "Rename",
                    Action::RenameRecent(item.meeting_id.clone()),
                    data.connected && data.has_directory && !data.busy,
                    None,
                )),
        );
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
        for (heading, items) in [
            ("Decisions", &notes.findings),
            ("Next steps", &notes.proposals),
        ] {
            let mut section = div()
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
                for (idx, entry) in items.iter().enumerate() {
                    section = section.child(render_note_card(idx, entry, segments, controls.tx, p));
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
        .w(px(420.))
        .max_w_full()
        .flex_none()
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
                false,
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

    div()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(1140.))
        .mx_auto()
        .px(px(24.))
        .py(px(24.))
        .gap(px(20.))
        .child(render_subnav(data.screen, controls))
        .child(head)
        .child(meta)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_start()
                .w_full()
                .gap(px(36.))
                .child(summary_col)
                .child(right_card),
        )
}

pub(super) fn render_disconnected_idle(data: &IdleData<'_>, controls: &Controls<'_>) -> Div {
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
        .child(render_subnav(data.screen, controls))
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
    div()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(1140.))
        .mx_auto()
        .px(px(24.))
        .py(px(24.))
        .gap(px(22.))
        .child(render_subnav(data.screen, controls))
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(14.))
                .py(px(56.))
                .px(px(24.))
                .rounded(px(18.))
                .border_1()
                .border_color(rgb(p.divider))
                .bg(rgb(p.sheet))
                .child(visuals::section_kicker("MEETING ENDED", p))
                .child(title("No speech detected"))
                .child(caption(
                    "No transcript was created. Check the audio source before the next call.",
                    p,
                ))
                .child(
                    row()
                        .gap(px(8.))
                        .child(controls.button(
                            "empty-new",
                            "New meeting",
                            Action::OpenScreen(23),
                            true,
                            None,
                        ))
                        .child(controls.button(
                            "empty-sources",
                            "Audio sources",
                            Action::OpenScreen(42),
                            true,
                            None,
                        )),
                ),
        )
}
