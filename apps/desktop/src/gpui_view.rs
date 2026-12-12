use std::{rc::Rc, time::Duration};

use gpui::{
    AnimationExt as _, AnyElement, App, ClipboardItem, Div, ElementId, FocusHandle, Role,
    ScrollHandle, SharedString, Stateful, Toggled, Window, div, prelude::*, px, rgb,
};

use crate::ui::{self, Intent, PendingDelivery, PendingInputAction, Read};
mod project_page;
mod team_page;
mod transcript_notice;
mod transcript_selection;
mod usage_page;
pub use crate::view::RailFilter;
pub use crate::view::RequestKey;
pub use transcript_selection::TranscriptUi;
use transcript_selection::{
    Scope, Scoper, TranscriptText, bubble_click, feedback_view, message_overlay, tracker,
};

pub(crate) const ACTIVITY_RAIL_WIDTH: f32 = 80.;

pub(crate) trait SceneProbe: ParentElement + Sized {
    fn scene_probe(self, _name: &str) -> Self {
        #[cfg(feature = "visual-fixture")]
        if crate::gpui_host::visual_fixture::probing() {
            let name = _name.to_owned();
            return self.child(
                gpui::canvas(
                    move |bounds, _, _| crate::gpui_host::visual_fixture::record(&name, bounds),
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        }
        self
    }
}

impl<T: ParentElement> SceneProbe for T {}

pub(crate) fn action_button(
    id: String,
    text: String,
    label: String,
    pressed: Option<bool>,
    activate: Rc<dyn Fn()>,
) -> Stateful<Div> {
    action_button_with_body(id, text, label, pressed, activate)
}

pub(crate) fn disabled_button(id: String, text: &str, label: String) -> Stateful<Div> {
    div()
        .scene_probe(&id)
        .debug_selector(|| id.clone())
        .id(id)
        .role(Role::Button)
        .aria_label(format!("{label}, unavailable"))
        .px_2()
        .py_1()
        .rounded_sm()
        .opacity(0.6)
        .child(text.to_owned())
}

pub(crate) fn action_button_with_body(
    id: String,
    body: impl IntoElement,
    label: String,
    pressed: Option<bool>,
    activate: Rc<dyn Fn()>,
) -> Stateful<Div> {
    action_button_with_context(id, body, label, pressed, Rc::new(move |_| activate()))
}

fn action_button_with_context(
    id: String,
    body: impl IntoElement,
    label: String,
    pressed: Option<bool>,
    activate: Rc<dyn Fn(&mut App)>,
) -> Stateful<Div> {
    let keyboard = activate.clone();
    div()
        .scene_probe(&id)
        .debug_selector(|| id.clone())
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .when_some(pressed, |element, pressed| {
            element.aria_toggled(if pressed {
                Toggled::True
            } else {
                Toggled::False
            })
        })
        .when(pressed == Some(true), |button| {
            button.font_weight(gpui::FontWeight::SEMIBOLD)
        })
        .focusable()
        .tab_stop(true)
        .px_2()
        .py_1()
        .rounded_sm()
        .cursor_pointer()
        .focus_visible(|style| style.underline())
        .child(body)
        .on_key_down(move |event, _, cx| {
            if event.keystroke.key == "enter" || event.keystroke.key == "space" {
                keyboard(cx);
                cx.stop_propagation();
            }
        })
        .on_click(move |_, _, cx| {
            activate(cx);
            cx.stop_propagation();
        })
}

pub fn navigation(state: &ui::State, submit: Rc<dyn Fn(Intent)>) -> Stateful<Div> {
    navigation_with_palette(
        state,
        submit,
        crate::presentation::shell_palette("dark", true),
    )
}

fn navigation_with_palette(
    state: &ui::State,
    submit: Rc<dyn Fn(Intent)>,
    palette: crate::presentation::ShellPalette,
) -> Stateful<Div> {
    let mut bar = div()
        .id("navigation")
        .scene_probe("activity-rail")
        .role(Role::Group)
        .aria_label("Navigation")
        .flex()
        .flex_col()
        .flex_none()
        .items_center()
        .w(gpui::px(ACTIVITY_RAIL_WIDTH))
        .gap_1()
        .py_2()
        .border_r_1()
        .border_color(rgb(palette.subtle))
        .bg(rgb(palette.chrome));
    for page in crate::view::ACTIVITY_DESTINATIONS {
        let name = crate::view::PageLabel::label(page);
        let navigate = submit.clone();
        if page == ui::Page::Settings {
            bar = bar.child(div().flex_1());
        }
        let current = state.page == page;
        bar = bar.child(
            action_button(
                format!("navigation-{name}"),
                name.into(),
                name.into(),
                Some(current),
                Rc::new(move || navigate(Intent::Show(page))),
            )
            .debug_selector(|| format!("activity-destination-{name}"))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(gpui::px(72.))
            .min_h(gpui::px(56.))
            .rounded(gpui::px(6.))
            .border_2()
            .border_color(gpui::transparent_black())
            .text_size(gpui::px(12.))
            .text_color(rgb(palette.secondary_ink))
            .when(!current, |button| {
                button.hover(move |style| style.bg(rgb(palette.hover)).text_color(rgb(palette.ink)))
            })
            .focus_visible(move |style| style.border_color(rgb(palette.focus)))
            .when(current, |button| {
                button
                    .bg(rgb(palette.current))
                    .text_color(rgb(palette.current_ink))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_2()
                            .bottom_2()
                            .w(gpui::px(2.))
                            .rounded_full()
                            .bg(rgb(palette.current_ink)),
                    )
            }),
        );
    }
    bar
}

pub fn connection_banner(state: &ui::State, submit: Rc<dyn Fn(Intent)>) -> impl IntoElement {
    let mut panel = div()
        .id("connection-banner")
        .role(Role::Group)
        .aria_label("Backend status")
        .flex()
        .gap_2();
    let Some(banner) =
        crate::view::connection_banner(&state.connection, state.preferences_error.as_deref())
    else {
        return panel;
    };
    panel = panel.child(
        div()
            .id("connection-error")
            .role(Role::Alert)
            .child(banner.message),
    );
    if let Some(message) = banner.own_backend {
        panel = panel.child(message);
    }
    for action in banner.actions {
        let submit = submit.clone();
        panel = panel.child(action_button(
            format!("connection-{}", action.label()),
            action.label().into(),
            action.label().into(),
            None,
            Rc::new(move || submit(action.intent())),
        ));
    }
    panel
}

pub fn workspace_shell(
    state: &ui::State,
    focus: &FocusHandle,
    submit: Rc<dyn Fn(Intent)>,
    rail: AnyElement,
    content: AnyElement,
    palette: crate::presentation::ShellPalette,
) -> impl IntoElement {
    div()
        .track_focus(focus)
        .flex()
        .flex_col()
        .size_full()
        .on_key_down(|event, window, cx| {
            if event.keystroke.key == "tab" {
                if event.keystroke.modifiers.shift {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
                cx.stop_propagation();
            }
        })
        .child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(navigation_with_palette(state, submit.clone(), palette))
                .child(rail)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .child(connection_banner(state, submit))
                        .child(content),
                ),
        )
}

pub(crate) const SHELL_INLINE_INSET: f32 = 16.;
const CONVERSATION_INLINE_GUTTER: f32 = 48.;
const CONVERSATION_SCROLL_CLEARANCE: f32 = 6.;
pub(crate) const CONVERSATION_OUTER_MAX: f32 =
    1024. + 2. * CONVERSATION_INLINE_GUTTER + CONVERSATION_SCROLL_CLEARANCE;

pub(crate) fn conversation_inset() -> Div {
    let inset = CONVERSATION_INLINE_GUTTER - SHELL_INLINE_INSET;
    div()
        .w_full()
        .min_w_0()
        .flex_none()
        .pl(gpui::px(inset))
        .pr(gpui::px(inset + CONVERSATION_SCROLL_CLEARANCE))
}

#[allow(clippy::too_many_arguments)]
pub fn chat(
    state: &ui::State,
    presentation: crate::presentation::Presentation,
    palette: crate::presentation::ShellPalette,
    animate: bool,
    submit: Rc<dyn Fn(Intent)>,
    save_attachment: Rc<dyn Fn(u64, String, String, String)>,
    _open_request: Rc<dyn Fn(RequestKey)>,
    composer: AnyElement,
    interaction: &TranscriptUi,
) -> Div {
    div()
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        .child(transcript(
            state,
            presentation,
            palette,
            animate,
            submit.clone(),
            save_attachment,
            interaction,
        ))
        .child(pending_inputs(state, submit, interaction))
        .child(conversation_inset().child(composer))
}

fn delivery_status_view(
    id: &str,
    status: ui::DeliveryStatus,
    palette: crate::presentation::ShellPalette,
    animate: bool,
) -> AnyElement {
    let probe = format!("delivery-status-{id}");
    match status {
        ui::DeliveryStatus::Sending => {
            let selector = format!("delivery-sending-{id}");
            let mut dots = div()
                .id(probe.clone())
                .scene_probe(&probe)
                .debug_selector(move || selector.clone())
                .role(Role::Status)
                .aria_label("Sending")
                .flex()
                .items_end()
                .justify_end()
                .h(px(16.))
                .gap(px(3.));
            for index in 0..3u8 {
                let dot = div()
                    .w(px(4.))
                    .h(px(4.))
                    .rounded_full()
                    .bg(rgb(palette.secondary_ink));
                if animate {
                    let phase = f32::from(index) * 0.2;
                    let anim_id = ElementId::Name(format!("sending-dot-{id}-{index}").into());
                    dots = dots.child(dot.with_animation(
                        anim_id,
                        gpui::Animation::new(Duration::from_millis(900)).repeat_synced(),
                        move |dot, delta| {
                            let p = (delta - phase).rem_euclid(1.0);
                            let bounce = if p < 0.5 {
                                (p * std::f32::consts::TAU).sin().max(0.0)
                            } else {
                                0.0
                            };
                            dot.mb(px(bounce * 3.0)).opacity(0.35 + 0.65 * bounce)
                        },
                    ));
                } else {
                    dots = dots.child(dot.opacity(0.65));
                }
            }
            dots.into_any_element()
        }
        ui::DeliveryStatus::Sent => {
            let selector = format!("delivery-sent-{id}");
            div()
                .id(probe.clone())
                .scene_probe(&probe)
                .debug_selector(move || selector.clone())
                .role(Role::Status)
                .aria_label("Sent")
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child("✓")
                .into_any_element()
        }
        ui::DeliveryStatus::Read => {
            let selector = format!("delivery-read-{id}");
            div()
                .id(probe.clone())
                .scene_probe(&probe)
                .debug_selector(move || selector.clone())
                .role(Role::Status)
                .aria_label("Read by YCoding")
                .text_size(px(12.))
                .text_color(rgb(palette.current_ink))
                .child("✓✓")
                .into_any_element()
        }
    }
}

fn user_bubble_shell(id: &str, palette: crate::presentation::ShellPalette) -> Div {
    let probe = format!("user-bubble-{id}");
    let selector = probe.clone();
    div()
        .scene_probe(&probe)
        .debug_selector(move || selector.clone())
        .flex()
        .flex_col()
        .gap_1()
        .max_w(px(672.))
        .min_w_0()
        .px_3()
        .py_2()
        .rounded(px(12.))
        .bg(rgb(palette.current))
        .text_color(rgb(palette.ink))
}

pub fn workspace_rows(
    state: &ui::State,
    submit: Rc<dyn Fn(Intent)>,
    width: gpui::Pixels,
    composer: Option<AnyElement>,
    open_request: Option<Rc<dyn Fn(RequestKey)>>,
    palette: crate::presentation::ShellPalette,
) -> AnyElement {
    if state.page == ui::Page::Usage {
        return usage_page::Page {
            state: state.clone(),
            submit,
            palette,
            width,
        }
        .into_any_element();
    }
    if state.page == ui::Page::Team {
        return div()
            .flex()
            .flex_col()
            .min_h_0()
            .flex_1()
            .child(team_page::Page {
                state: state.clone(),
                submit,
                width,
                open_request,
            })
            .children(composer)
            .into_any_element();
    }
    let mut panel = div()
        .id("workspace-rows")
        .role(Role::Group)
        .aria_label("Workspace")
        .flex()
        .flex_col()
        .min_h_0()
        .gap_2()
        .overflow_y_scroll();
    let (rows, actionable_revision) = match &state.workspace {
        Read::Unavailable => return panel.child("Workspace unavailable.").into_any_element(),
        Read::Loading => return panel.child("Loading workspace…").into_any_element(),
        Read::Failed(error) => {
            return panel
                .child(crate::view::safe_text(error))
                .into_any_element();
        }
        Read::Ready(_) => match crate::view::displayable_at(&state.workspace, &state.connection) {
            Some(pair) => pair,
            None => return panel.child("Workspace unavailable.").into_any_element(),
        },
    };
    if state.page == ui::Page::Projects
        && let Some((projects, project_rev)) =
            crate::view::displayable_at(&state.projects, &state.connection)
        && !projects.is_empty()
    {
        panel = panel.child(project_page::boards(state, projects, project_rev, &submit));
        if rows.is_empty() {
            return panel.into_any_element();
        }
    }
    if rows.is_empty() {
        return panel
            .child("Nothing was reported for this view.")
            .into_any_element();
    }
    for (index, row) in rows.iter().enumerate() {
        let title = crate::view::safe_text(&row.title);
        panel = panel
            .child(title.clone())
            .child(crate::view::display(&row.details));
        if let Some(id) = &row.session_id {
            let button_id = format!("workspace-session-{index}");
            let label = format!("Open Session: {title}");
            if let Some(revision) = actionable_revision {
                let session_id = id.clone();
                let action = submit.clone();
                panel = panel.child(action_button(
                    button_id,
                    "Open Session".into(),
                    label,
                    None,
                    Rc::new(move || {
                        action(Intent::SelectSession {
                            revision,
                            session_id: session_id.clone(),
                        })
                    }),
                ));
            } else {
                panel = panel.child(disabled_button(button_id, "Open Session", label));
            }
        }
    }
    panel.into_any_element()
}

pub(crate) fn request_label(request: &ui::PendingRequest) -> String {
    crate::view::request_header(request, None, None)
}

#[derive(IntoElement)]
pub(crate) struct ChildQuestion {
    pub(crate) row: ui::PendingRequest,
    pub(crate) editing: bool,
}

impl RenderOnce for ChildQuestion {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let amber = match window.appearance() {
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark => 0xfed7a3,
            _ => 0x543600,
        };
        div()
            .id(format!("child-question-{}-{}", self.row.id, self.editing))
            .flex()
            .flex_col()
            .gap_1()
            .text_color(rgb(amber))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(crate::view::request_header(&self.row, None, None)),
            )
            .child(
                div()
                    .id("child-question-content")
                    .min_w_0()
                    .max_h(gpui::px(82.))
                    .overflow_y_scroll()
                    .child(crate::view::display(&self.row.details)),
            )
    }
}

pub fn requests(state: &ui::State, open: Rc<dyn Fn(RequestKey)>) -> impl IntoElement {
    let mut panel = div()
        .id("requests")
        .role(Role::Group)
        .aria_label("Pending requests")
        .flex()
        .flex_col()
        .gap_2()
        .max_h(gpui::px(128.))
        .overflow_y_scroll();
    let (requests, actionable_revision) = match &state.chat.requests {
        Read::Unavailable => return panel.child("Requests unavailable."),
        Read::Loading => return panel.child("Loading requests…"),
        Read::Failed(error) => return panel.child(crate::view::safe_text(error)),
        Read::Ready(_) => {
            match crate::view::displayable_at(&state.chat.requests, &state.connection) {
                Some(pair) => pair,
                None => return panel.child("Requests unavailable."),
            }
        }
    };
    if !requests
        .iter()
        .any(|item| !matches!(item.kind, ui::RequestKind::Review(_)))
    {
        return panel.child("No pending requests for this Session.");
    }
    for item in requests
        .iter()
        .filter(|item| !matches!(item.kind, ui::RequestKind::Review(_)))
    {
        let child = matches!(item.kind, ui::RequestKind::ChildQuestion { .. });
        if child {
            panel = panel.child(ChildQuestion {
                row: item.clone(),
                editing: false,
            });
            if crate::view::child_answer_blocked(state) {
                continue;
            }
        }
        let title = request_label(item);
        let button_id = format!("request-{}-{}", item.owner_session_id, item.id);
        let text = if child {
            "Answer".into()
        } else {
            title.clone()
        };
        let label = if child {
            format!("Answer {title}")
        } else {
            format!("Open request: {title}")
        };
        panel = panel.when(!child, |panel| {
            panel.child(crate::view::display(&item.details))
        });
        if let Some(revision) = actionable_revision {
            let key = RequestKey::new(revision, item);
            let action = open.clone();
            panel = panel.child(action_button(
                button_id,
                text,
                label,
                None,
                Rc::new(move || action(key.clone())),
            ));
        } else {
            panel = panel.child(disabled_button(button_id, &text, label));
        }
    }
    panel
}

pub(crate) fn dots_origin_badge(
    session_id: &str,
    palette: crate::presentation::ShellPalette,
) -> Stateful<Div> {
    let id = format!("dots-origin-{session_id}");
    div()
        .scene_probe(&id)
        .debug_selector(|| id.clone())
        .id(id)
        .flex_none()
        .self_center()
        .px_2()
        .py(px(1.))
        .rounded_full()
        .border_1()
        .border_color(rgb(palette.field_edge))
        .bg(rgb(palette.raised))
        .text_size(px(12.))
        .text_color(rgb(palette.secondary_ink))
        .child("Dots")
}

pub(crate) fn dot_thread_badge(
    id: &str,
    palette: crate::presentation::ShellPalette,
) -> Stateful<Div> {
    let owned = id.to_owned();
    div()
        .scene_probe(&owned)
        .debug_selector({
            let selector = owned.clone();
            move || selector.clone()
        })
        .id(owned)
        .flex_none()
        .self_center()
        .px_2()
        .py(px(1.))
        .rounded_full()
        .border_1()
        .border_color(rgb(palette.subtle))
        .bg(rgb(palette.raised))
        .text_size(px(12.))
        .text_color(rgb(palette.secondary_ink))
        .child("Dot")
}

pub(crate) fn dot_status_badge(
    id: &str,
    status: &str,
    palette: crate::presentation::ShellPalette,
) -> Stateful<Div> {
    let owned = id.to_owned();
    let (bg, border, ink) = match status {
        "Active" => (palette.current, palette.green_graphic, palette.current_ink),
        "Waiting on approval" | "Waiting on input" => {
            (palette.raised, palette.amber_graphic, palette.ink)
        }
        "Error" => (palette.raised, palette.coral_graphic, palette.ink),
        _ => (palette.raised, palette.subtle, palette.secondary_ink),
    };
    div()
        .scene_probe(&owned)
        .debug_selector({
            let selector = owned.clone();
            move || selector.clone()
        })
        .id(owned)
        .flex_none()
        .self_center()
        .px_2()
        .py(px(1.))
        .rounded_full()
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(bg))
        .text_size(px(12.))
        .text_color(rgb(ink))
        .child(status.to_owned())
}

pub fn dot_thread_turns(
    dot: &ui::DotThreadView,
    theme: &'static str,
    palette: crate::presentation::ShellPalette,
    animate: bool,
) -> Stateful<Div> {
    let mut track = div()
        .scene_probe("conversation-track")
        .debug_selector(|| "conversation-track".into())
        .flex()
        .flex_col()
        .gap_3()
        .w_full()
        .min_w_0()
        .py_2();
    let mut confirmed_ids = std::collections::HashSet::new();
    if dot.loading && dot.turns.is_empty() && dot.outbox.is_empty() {
        track = track.child(
            div()
                .text_size(px(13.))
                .text_color(rgb(palette.secondary_ink))
                .child("Loading Dot thread…"),
        );
    } else if dot.turns.is_empty() && dot.outbox.is_empty() {
        track = track.child(
            div()
                .text_size(px(13.))
                .text_color(rgb(palette.secondary_ink))
                .child("No turns in this Dot thread yet."),
        );
    } else {
        for turn in &dot.turns {
            let turn_read = matches!(
                turn.status.as_deref(),
                Some("inProgress" | "completed" | "interrupted" | "failed")
            ) || turn
                .items
                .iter()
                .any(|item| matches!(item, ui::DotTurnItem::AgentMessage { .. }));
            let mut turn_box = div()
                .id(format!("dot-turn-{}", turn.turn_id))
                .debug_selector({
                    let id = format!("dot-turn-{}", turn.turn_id);
                    move || id.clone()
                })
                .flex()
                .flex_col()
                .gap_2()
                .w_full()
                .min_w_0();
            for row in crate::dot_thread::turn_rows(&turn.items) {
                match row {
                    crate::dot_thread::DotTurnRow::UserMessage {
                        item_id,
                        text,
                        truncated,
                    } => {
                        confirmed_ids.insert(item_id);
                        let safe = crate::view::safe_text(text);
                        let mut bubble = div()
                            .id(format!("dot-item-{item_id}"))
                            .debug_selector({
                                let id = format!("dot-item-{item_id}");
                                move || id.clone()
                            })
                            .flex()
                            .flex_col()
                            .gap_1()
                            .max_w(px(672.))
                            .min_w_0()
                            .px_3()
                            .py_2()
                            .rounded(px(12.))
                            .bg(rgb(palette.current))
                            .text_color(rgb(palette.ink))
                            .child(markdown_evidence(
                                &format!("dot-user-md-{item_id}"),
                                &safe,
                                theme,
                                "User table",
                            ));
                        if truncated {
                            bubble = bubble.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(palette.secondary_ink))
                                    .child("Truncated"),
                            );
                        }
                        let delivery = if turn_read {
                            ui::DeliveryStatus::Read
                        } else {
                            ui::DeliveryStatus::Sent
                        };
                        turn_box = turn_box.child(
                            div()
                                .flex()
                                .flex_col()
                                .items_end()
                                .gap_1()
                                .w_full()
                                .min_w_0()
                                .child(bubble)
                                .child(delivery_status_view(item_id, delivery, palette, animate)),
                        );
                    }
                    crate::dot_thread::DotTurnRow::AgentMessage {
                        item_id,
                        text,
                        truncated,
                    } => {
                        let safe = crate::view::safe_text(text);
                        let mut message = div()
                            .id(format!("dot-item-{item_id}"))
                            .debug_selector({
                                let id = format!("dot-item-{item_id}");
                                move || id.clone()
                            })
                            .flex()
                            .flex_col()
                            .gap_1()
                            .w_full()
                            .min_w_0()
                            .child(
                                div().flex().items_center().gap_2().child(
                                    div()
                                        .text_size(px(12.))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(palette.secondary_ink))
                                        .child("Dot"),
                                ),
                            )
                            .child(div().w_full().min_w_0().text_color(rgb(palette.ink)).child(
                                markdown_evidence(
                                    &format!("dot-agent-md-{item_id}"),
                                    &safe,
                                    theme,
                                    "Dot table",
                                ),
                            ));
                        if truncated {
                            message = message.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(palette.secondary_ink))
                                    .child("Message truncated"),
                            );
                        }
                        turn_box = turn_box.child(message);
                    }
                    crate::dot_thread::DotTurnRow::CommandExecution {
                        item_id,
                        command,
                        exit_code,
                    } => {
                        let failed = exit_code.is_some_and(|code| code != 0);
                        let (status_text, border_color, status_ink) = match exit_code {
                            Some(0) => (
                                "Succeeded · exit 0".to_owned(),
                                palette.subtle,
                                palette.current_ink,
                            ),
                            Some(code) => (
                                format!("Failed · exit {code}"),
                                palette.coral_graphic,
                                palette.coral_graphic,
                            ),
                            None => ("Running".to_owned(), palette.subtle, palette.secondary_ink),
                        };
                        turn_box = turn_box.child(
                            div()
                                .id(format!("dot-item-{item_id}"))
                                .debug_selector({
                                    let id = format!("dot-item-{item_id}");
                                    move || id.clone()
                                })
                                .flex()
                                .flex_col()
                                .gap_1()
                                .w_full()
                                .min_w_0()
                                .px_3()
                                .py_2()
                                .rounded(px(6.))
                                .bg(rgb(palette.raised))
                                .border_1()
                                .border_color(rgb(border_color))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_1()
                                                .text_size(px(12.))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(rgb(palette.secondary_ink))
                                                .child("⌘")
                                                .child("Command"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(if failed {
                                                    gpui::FontWeight::SEMIBOLD
                                                } else {
                                                    gpui::FontWeight::NORMAL
                                                })
                                                .text_color(rgb(status_ink))
                                                .child(status_text),
                                        ),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(px(12.))
                                        .text_color(rgb(palette.ink))
                                        .child(crate::view::safe_text(command)),
                                ),
                        );
                    }
                    crate::dot_thread::DotTurnRow::FileChange { item_id, paths } => {
                        let count_label = match paths.len() {
                            0 => "No paths reported".to_owned(),
                            1 => "1 file".to_owned(),
                            count => format!("{count} files"),
                        };
                        let mut card = div()
                            .id(format!("dot-item-{item_id}"))
                            .debug_selector({
                                let id = format!("dot-item-{item_id}");
                                move || id.clone()
                            })
                            .flex()
                            .flex_col()
                            .gap_1()
                            .w_full()
                            .min_w_0()
                            .px_3()
                            .py_2()
                            .rounded(px(6.))
                            .bg(rgb(palette.raised))
                            .border_1()
                            .border_color(rgb(palette.subtle))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .text_size(px(12.))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(palette.secondary_ink))
                                            .child("✎")
                                            .child("File changes"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(rgb(palette.secondary_ink))
                                            .child(count_label),
                                    ),
                            );
                        if !paths.is_empty() {
                            let mut list = div().flex().flex_col().gap(px(2.)).min_w_0();
                            for path in paths {
                                list = list.child(
                                    div()
                                        .min_w_0()
                                        .text_size(px(12.))
                                        .text_color(rgb(palette.ink))
                                        .child(crate::view::safe_text(path)),
                                );
                            }
                            card = card.child(list);
                        }
                        turn_box = turn_box.child(card);
                    }
                    crate::dot_thread::DotTurnRow::ActivityGroup {
                        first_item_id,
                        label,
                        reasoning,
                        glyph,
                        ..
                    } => {
                        let mut activity = div()
                            .id(format!("dot-item-{first_item_id}"))
                            .scene_probe(&format!("dot-activity-{first_item_id}"))
                            .debug_selector({
                                let id = format!("dot-item-{first_item_id}");
                                move || id.clone()
                            })
                            .role(Role::Group)
                            .aria_label(label.clone())
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py(px(3.))
                            .rounded(px(4.))
                            .bg(rgb(palette.raised))
                            .text_size(px(12.))
                            .text_color(rgb(palette.secondary_ink));
                        activity = if reasoning {
                            activity.child(reasoning_icon())
                        } else {
                            activity.child(div().flex_none().child(glyph))
                        };
                        turn_box = turn_box.child(activity.child(label));
                    }
                }
            }
            if let Some(status) = turn
                .status
                .as_deref()
                .filter(|status| *status != "completed")
            {
                let label = crate::dot_thread::turn_status_label(status);
                turn_box = turn_box.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(12.))
                        .text_color(rgb(palette.secondary_ink))
                        .child("•")
                        .child(label),
                );
            }
            track = track.child(turn_box);
        }
    }
    for item in &dot.outbox {
        if confirmed_ids.contains(item.client_message_id.as_str()) {
            continue;
        }
        let safe = crate::view::safe_text(&item.text);
        let id = &item.client_message_id;
        let bubble = div()
            .id(format!("dot-item-{id}"))
            .debug_selector({
                let selector = format!("dot-item-{id}");
                move || selector.clone()
            })
            .flex()
            .flex_col()
            .gap_1()
            .max_w(px(672.))
            .min_w_0()
            .px_3()
            .py_2()
            .rounded(px(12.))
            .bg(rgb(palette.current))
            .text_color(rgb(palette.ink))
            .child(markdown_evidence(
                &format!("dot-user-md-{id}"),
                &safe,
                theme,
                "User table",
            ));
        track = track.child(
            div()
                .flex()
                .flex_col()
                .items_end()
                .gap_1()
                .w_full()
                .min_w_0()
                .child(bubble)
                .child(delivery_status_view(id, item.status, palette, animate)),
        );
    }
    div()
        .id("dot-thread-turns")
        .scene_probe("dot-thread-turns")
        .debug_selector(|| "dot-thread-turns".into())
        .role(Role::Group)
        .aria_label("Dot thread turns")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .overflow_y_scroll()
        .child(conversation_inset().child(track))
}

pub fn dot_threads_rail(
    state: &ui::State,
    submit: Rc<dyn Fn(Intent)>,
    palette: crate::presentation::ShellPalette,
) -> impl IntoElement {
    let mut panel = div()
        .id("dot-threads-rail")
        .scene_probe("dot-threads-rail")
        .debug_selector(|| "dot-threads-rail".into())
        .role(Role::Group)
        .aria_label("Dot threads")
        .flex()
        .flex_col()
        .gap_2()
        .min_h_0()
        .flex_1()
        .overflow_y_scroll();
    let actionable_revision = match &state.dot_threads {
        Read::Unavailable => {
            let text = if state.connection.revision().is_some() {
                "Dot threads unavailable. Enable Dots access to browse cloud threads."
            } else {
                "Dot threads unavailable."
            };
            return panel.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(text),
            );
        }
        Read::Loading => {
            return panel.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_ink))
                    .child("Loading Dot threads…"),
            );
        }
        Read::Failed(error) => {
            return panel.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(palette.coral_graphic))
                    .child(crate::view::safe_text(error)),
            );
        }
        Read::Ready(_) => {
            match crate::view::displayable_at(&state.dot_threads, &state.connection) {
                Some((_, revision)) => revision,
                None => {
                    return panel.child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(palette.secondary_ink))
                            .child("Dot threads unavailable."),
                    );
                }
            }
        }
    };
    let groups = crate::view::displayable_grouped_dot_threads(state);
    if groups.is_empty() {
        let message = if state.dot_threads_search.trim().is_empty() {
            "No Dot threads yet."
        } else {
            "No Dot threads match your search."
        };
        return panel.child(
            div()
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child(message),
        );
    }
    let sections: [(&str, &str, &[&ui::DotThreadSummary], bool, bool); 3] = [
        ("pinned", "Pinned", &groups.pinned, true, false),
        ("active", "Active", &groups.active, false, false),
        ("archived", "Archived", &groups.archived, false, true),
    ];
    for (section_key, heading, threads, is_pinned, is_archived) in sections {
        if threads.is_empty() {
            continue;
        }
        let section_id = format!("dot-threads-section-{section_key}");
        let mut group = div()
            .id(section_id.clone())
            .scene_probe(&section_id)
            .debug_selector({
                let selector = section_id.clone();
                move || selector.clone()
            })
            .role(Role::Group)
            .aria_label(format!("{heading} Dot threads"))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_1()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.secondary_ink))
                    .child(format!("{heading} ({})", threads.len())),
            );
        for thread in threads {
            let thread_id = thread.thread_id.clone();
            let selected = state.dot_thread.as_ref().is_some_and(|active| {
                active.thread_id == thread_id
                    && actionable_revision.is_none_or(|revision| active.revision == revision)
            });
            let title = crate::view::safe_text(thread.title());
            let status_label = thread.status_label();
            let label = match status_label {
                Some(status) => format!("{title}, Dot thread, {status}"),
                None => format!("{title}, Dot thread"),
            };
            let pin_label = crate::view::dot_thread_pin_label(&title, is_pinned);
            let archive_label = crate::view::dot_thread_archive_label(&title, is_archived);
            let open_control = if actionable_revision.is_some() {
                let open = submit.clone();
                let open_id = thread_id.clone();
                action_button(
                    format!("dot-thread-{thread_id}"),
                    title.clone(),
                    label,
                    Some(selected),
                    Rc::new(move || open(Intent::OpenDotThread(open_id.clone()))),
                )
            } else {
                disabled_button(format!("dot-thread-{thread_id}"), &title, label)
            };
            let mut row = div()
                .scene_probe(&format!("dot-thread-row-{thread_id}"))
                .flex()
                .flex_col()
                .relative()
                .min_w_0()
                .gap_1()
                .px_2()
                .py_1()
                .rounded(gpui::px(6.))
                .when(selected, |row| {
                    row.bg(rgb(palette.current))
                        .text_color(rgb(palette.current_ink))
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top_2()
                                .bottom_2()
                                .w(gpui::px(2.))
                                .rounded_full()
                                .bg(rgb(palette.current_ink)),
                        )
                })
                .when(!selected, |row| {
                    row.hover(move |style| style.bg(rgb(palette.hover)))
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .min_w_0()
                        .gap_1()
                        .child(open_control.flex_1().min_w_0())
                        .child(dot_thread_badge(
                            &format!("dot-thread-badge-{}", thread.thread_id),
                            palette,
                        )),
                );
            let mut meta_bar = div().flex().items_center().flex_wrap().gap_1().pl_2();
            if let Some(status) = status_label {
                meta_bar = meta_bar.child(dot_status_badge(
                    &format!("dot-thread-status-{}", thread.thread_id),
                    status,
                    palette,
                ));
            }
            let pin_text = if is_pinned { "Unpin" } else { "Pin" };
            let archive_text = if is_archived { "Unarchive" } else { "Archive" };
            let pin_control = if actionable_revision.is_some() {
                let pin_submit = submit.clone();
                let pin_id = thread_id.clone();
                action_button(
                    format!("pin-dot-thread-{}", thread.thread_id),
                    pin_text.into(),
                    pin_label,
                    Some(is_pinned),
                    Rc::new(move || {
                        pin_submit(Intent::PinDotThread {
                            thread_id: pin_id.clone(),
                            pinned: !is_pinned,
                        })
                    }),
                )
            } else {
                disabled_button(
                    format!("pin-dot-thread-{}", thread.thread_id),
                    pin_text,
                    pin_label,
                )
            };
            let archive_control = if actionable_revision.is_some() {
                let archive_submit = submit.clone();
                let archive_id = thread_id.clone();
                action_button(
                    format!("archive-dot-thread-{}", thread.thread_id),
                    archive_text.into(),
                    archive_label,
                    Some(is_archived),
                    Rc::new(move || {
                        archive_submit(Intent::ArchiveDotThread {
                            thread_id: archive_id.clone(),
                            archived: !is_archived,
                        })
                    }),
                )
            } else {
                disabled_button(
                    format!("archive-dot-thread-{}", thread.thread_id),
                    archive_text,
                    archive_label,
                )
            };
            meta_bar = meta_bar
                .child(
                    pin_control
                        .text_size(px(12.))
                        .text_color(rgb(palette.secondary_ink)),
                )
                .child(
                    archive_control
                        .text_size(px(12.))
                        .text_color(rgb(palette.secondary_ink)),
                );
            row = row.child(meta_bar);
            group = group.child(row);
        }
        panel = panel.child(group);
    }
    panel
}

pub fn session_rail(
    state: &ui::State,
    searched: bool,
    filter: RailFilter,
    submit: Rc<dyn Fn(Intent)>,
    set_filter: Rc<dyn Fn(RailFilter)>,
    palette: crate::presentation::ShellPalette,
) -> impl IntoElement {
    let mut panel = div()
        .id("session-rail")
        .role(Role::Group)
        .aria_label("Sessions")
        .flex()
        .flex_col()
        .gap_2()
        .min_h_0()
        .flex_1()
        .overflow_y_scroll();
    let reconnecting = matches!(state.connection.phase, ui::ConnectionPhase::Reconnecting);
    let (page, actionable_revision) = match &state.sessions {
        Read::Failed(_) => {
            if state.connection.revision().is_some() {
                let new_chat = submit.clone();
                panel = panel.child(action_button(
                    "new-chat".into(),
                    "New Chat".into(),
                    "New Chat".into(),
                    None,
                    Rc::new(move || new_chat(Intent::NewChat)),
                ));
            } else if reconnecting {
                panel = panel.child(disabled_button(
                    "new-chat".into(),
                    "New Chat",
                    "New Chat".into(),
                ));
            }
            return panel.child("Sessions could not be read. Check the connection and refresh.");
        }
        Read::Ready(_) => {
            let pair = crate::view::displayable_at(&state.sessions, &state.connection);
            if state.connection.revision().is_some() && pair.is_some_and(|(_, rev)| rev.is_some()) {
                let new_chat = submit.clone();
                panel = panel.child(action_button(
                    "new-chat".into(),
                    "New Chat".into(),
                    "New Chat".into(),
                    None,
                    Rc::new(move || new_chat(Intent::NewChat)),
                ));
            } else if state.connection.revision().is_some() || reconnecting {
                panel = panel.child(disabled_button(
                    "new-chat".into(),
                    "New Chat",
                    "New Chat".into(),
                ));
            }
            match pair {
                Some(pair) => pair,
                None => return panel.child("Sessions unavailable."),
            }
        }
        Read::Loading => {
            if state.connection.revision().is_some() {
                let new_chat = submit.clone();
                panel = panel.child(action_button(
                    "new-chat".into(),
                    "New Chat".into(),
                    "New Chat".into(),
                    None,
                    Rc::new(move || new_chat(Intent::NewChat)),
                ));
            } else if reconnecting {
                panel = panel.child(disabled_button(
                    "new-chat".into(),
                    "New Chat",
                    "New Chat".into(),
                ));
            }
            return panel.child("Loading Sessions…");
        }
        Read::Unavailable => {
            if state.connection.revision().is_some() {
                let new_chat = submit.clone();
                panel = panel.child(action_button(
                    "new-chat".into(),
                    "New Chat".into(),
                    "New Chat".into(),
                    None,
                    Rc::new(move || new_chat(Intent::NewChat)),
                ));
                return panel.child("Loading Sessions…");
            }
            if reconnecting {
                panel = panel.child(disabled_button(
                    "new-chat".into(),
                    "New Chat",
                    "New Chat".into(),
                ));
            }
            return panel.child("Sessions unavailable.");
        }
    };
    let rail = crate::view::rail(&page.items, searched, filter);
    let footer = crate::view::rail_footer(rail.counts[0].1, page.next.is_some(), false);
    let mut filters = div().flex().flex_wrap().gap_1();
    for button in crate::view::filter_buttons(&rail, filter) {
        let change = set_filter.clone();
        filters = filters.child(action_button(
            format!("session-filter-{}", button.filter.label()),
            button.text,
            button.label,
            Some(button.pressed),
            Rc::new(move || change(button.filter)),
        ));
    }
    panel = panel.child(filters);
    if let Some(empty) = rail.empty {
        panel = panel.child(empty);
    }
    for section in rail.sections {
        panel = panel.child(section.key.label());
        for entry in section.entries {
            let session_id = entry.row.id.clone();
            let selected = state
                .chat
                .session
                .as_ref()
                .is_some_and(|session| session.id == entry.row.id);
            let title = crate::view::safe_text(&entry.row.title);
            let row_label = crate::view::safe_text(&entry.label);
            let pin_text = if entry.row.pinned { "Unpin" } else { "Pin" };
            let pin_label = crate::view::safe_text(&crate::view::pin_label(entry.row));
            let (select_control, pin_control) = if let Some(revision) = actionable_revision {
                let select = submit.clone();
                let open_id = session_id.clone();
                let intent = crate::view::pin_intent(revision, entry.row);
                let pin = submit.clone();
                (
                    action_button(
                        format!("session-{session_id}"),
                        title,
                        row_label,
                        Some(selected),
                        Rc::new(move || {
                            select(Intent::SelectSession {
                                revision,
                                session_id: open_id.clone(),
                            })
                        }),
                    ),
                    action_button(
                        format!("pin-{}", entry.row.id),
                        pin_text.into(),
                        pin_label,
                        None,
                        Rc::new(move || pin(intent.clone())),
                    ),
                )
            } else {
                (
                    disabled_button(format!("session-{session_id}"), &title, row_label),
                    disabled_button(format!("pin-{}", entry.row.id), pin_text, pin_label),
                )
            };
            let row = div()
                .scene_probe(&format!("session-list-row-{session_id}"))
                .flex()
                .items_center()
                .relative()
                .min_w_0()
                .gap_2()
                .when(selected, |row| {
                    row.rounded(gpui::px(6.))
                        .bg(rgb(palette.current))
                        .text_color(rgb(palette.current_ink))
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top_2()
                                .bottom_2()
                                .w(gpui::px(2.))
                                .rounded_full()
                                .bg(rgb(palette.current_ink)),
                        )
                })
                .child(select_control.flex_1().min_w_0())
                .when(
                    entry.row.origin.as_deref() == Some("dots-executor"),
                    |row| row.child(dots_origin_badge(&entry.row.id, palette)),
                )
                .child(pin_control);
            panel = panel.child(row);
        }
    }
    if let Some(archived) = rail.archived {
        panel = panel.child(archived);
    }
    if let (Some(cursor), Some((loaded, more))) = (&page.next, footer) {
        let more_control = if let Some(revision) = actionable_revision {
            let next = cursor.clone();
            action_button(
                "more-sessions".into(),
                more.into(),
                "Load more Sessions".into(),
                None,
                Rc::new(move || {
                    submit(Intent::MoreSessions {
                        revision,
                        cursor: next.clone(),
                    })
                }),
            )
        } else {
            disabled_button("more-sessions".into(), more, "Load more Sessions".into())
        };
        panel = panel.child(loaded).child(more_control);
    }
    panel
}

pub fn pending_inputs(
    state: &ui::State,
    submit: Rc<dyn Fn(Intent)>,
    interaction: &TranscriptUi,
) -> impl IntoElement {
    let mut panel = div()
        .id("pending-inputs")
        .role(Role::Group)
        .aria_label("Pending messages")
        .flex()
        .flex_col()
        .gap_2()
        .max_h(gpui::px(144.))
        .overflow_y_scroll();
    let Some(session) = &state.chat.session else {
        return panel;
    };
    match &state.chat.pending_inputs {
        Read::Unavailable => panel,
        Read::Loading => panel.child("Loading pending messages…"),
        Read::Failed(error) => panel.child(crate::view::safe_text(error)),
        Read::Ready(_) => {
            let Some((items, actionable_revision)) =
                crate::view::displayable_at(&state.chat.pending_inputs, &state.connection)
            else {
                return panel;
            };
            if items.is_empty() {
                return panel;
            }
            panel = panel.child(format!("Pending messages ({})", items.len()));
            for item in items {
                let mut row = div()
                    .id(format!("pending-row-{}", item.id))
                    .on_click(bubble_click(interaction, item.id.clone()))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(crate::view::safe_text(&item.text))
                    .child(match item.delivery {
                        PendingDelivery::Queue => "Queued",
                        PendingDelivery::Steer => "Steering",
                    });
                if !state.chat.pending_input_busy {
                    for (label, action) in [
                        ("Remove", PendingInputAction::Remove),
                        ("Steer", PendingInputAction::Steer),
                    ] {
                        let button_id = format!("{label}-{}", item.id);
                        let aria = format!("{label} pending message");
                        if let Some(revision) = actionable_revision {
                            let submit = submit.clone();
                            let session_id = session.id.clone();
                            let message_id = item.id.clone();
                            row = row.child(action_button(
                                button_id,
                                label.into(),
                                aria,
                                None,
                                Rc::new(move || {
                                    submit(Intent::ChangePendingInput {
                                        revision,
                                        session_id: session_id.clone(),
                                        message_id: message_id.clone(),
                                        action,
                                    })
                                }),
                            ));
                        } else {
                            row = row.child(disabled_button(button_id, label, aria));
                        }
                    }
                }
                panel = panel.child(row);
            }
            panel
        }
    }
}

pub fn transcript(
    state: &ui::State,
    presentation: crate::presentation::Presentation,
    palette: crate::presentation::ShellPalette,
    animate: bool,
    submit: Rc<dyn Fn(Intent)>,
    save_attachment: Rc<dyn Fn(u64, String, String, String)>,
    interaction: &TranscriptUi,
) -> impl IntoElement {
    interaction.begin(
        state
            .chat
            .session
            .as_ref()
            .and_then(|session| session.directory.as_deref()),
        palette.selection,
    );
    let overlay = message_overlay(state, interaction, &submit, palette);
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(
            div()
                .id("transcript")
                .scene_probe("transcript-scroll")
                .role(Role::Group)
                .aria_label("Transcript")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .track_scroll(interaction.scroll())
                .overflow_y_scroll()
                .child(conversation_inset().child(transcript_rows(
                    state,
                    presentation,
                    palette,
                    animate,
                    submit,
                    save_attachment,
                    interaction,
                ))),
        )
        .children(overlay)
        .children(feedback_view(interaction, palette))
}

fn transcript_rows(
    state: &ui::State,
    presentation: crate::presentation::Presentation,
    palette: crate::presentation::ShellPalette,
    animate: bool,
    submit: Rc<dyn Fn(Intent)>,
    save_attachment: Rc<dyn Fn(u64, String, String, String)>,
    interaction: &TranscriptUi,
) -> Div {
    let mut panel = div()
        .scene_probe("conversation-track")
        .debug_selector(|| "conversation-track".into())
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .min_w_0();
    let display_phase = matches!(
        state.connection.phase,
        ui::ConnectionPhase::Reconnecting | ui::ConnectionPhase::Ready { .. }
    );
    if let Some(history) = state.chat.transcript_pages.as_ref().filter(|history| {
        display_phase
            && state.chat.selected_session.as_deref() == Some(&history.page.session)
            && matches!(&state.chat.transcript, Read::Ready(transcript) if transcript.revision == history.revision)
    }) {
        let actionable = state.connection.revision() == Some(history.revision)
            && state.connection.generation == history.generation;
        if let Some(error) = &history.error {
            panel = panel.child(crate::view::safe_text(error));
        }
        if let Some(cursor) = &history.page.before {
            if history.loading {
                panel = panel.child("Reading older history…");
            } else if actionable {
                let intent = Intent::MoreTranscript {
                    revision: history.revision,
                    session_id: history.page.session.clone(),
                    cursor: cursor.clone(),
                };
                let submit = submit.clone();
                panel = panel.child(action_button(
                    "more-transcript".into(),
                    "Load older messages".into(),
                    "Load older messages".into(),
                    None,
                    Rc::new(move || submit(intent.clone())),
                ));
            } else {
                panel = panel.child(disabled_button(
                    "more-transcript".into(),
                    "Load older messages",
                    "Load older messages".into(),
                ));
            }
        }
    }
    let mut confirmed_ids = std::collections::HashSet::new();
    let messages = match &state.chat.transcript {
        Read::Ready(messages)
            if crate::view::displayable(&state.chat.transcript, &state.connection).is_some() =>
        {
            Some((
                messages,
                state
                    .connection
                    .revision()
                    .filter(|revision| *revision == messages.revision),
            ))
        }
        Read::Loading if state.chat.outbox.is_empty() => {
            return panel.child("Loading transcript…");
        }
        Read::Failed(error) if state.chat.outbox.is_empty() => {
            return panel.child(crate::view::safe_text(error));
        }
        _ if state.chat.outbox.is_empty() => return panel.child("Transcript unavailable."),
        _ => None,
    };
    if let Some((messages, actionable_revision)) = messages {
        let session_key = state
            .chat
            .selected_session
            .as_deref()
            .or_else(|| {
                state
                    .chat
                    .session
                    .as_ref()
                    .map(|session| session.id.as_str())
            })
            .unwrap_or("session");
        let history = state.chat.transcript_history.as_ref().filter(|history| {
            state.page == ui::Page::Chat
                && display_phase
                && state
                    .chat
                    .session
                    .as_ref()
                    .is_some_and(|session| session.id == history.session_id)
        });
        let records = history
            .and_then(|history| match &history.notices {
                Read::Ready(records) => Some(records.as_slice()),
                _ => None,
            })
            .unwrap_or_default();
        if messages.value.is_empty() && records.is_empty() && state.chat.outbox.is_empty() {
            panel = panel.child("No messages in this Session.");
        }
        let mut placements = transcript_notice::placements(&messages.value, records).into_iter();
        let scope = history.map(|history| history.session_id.as_str());
        let captured = crate::captured_origin::current(state);
        for message in &messages.value {
            confirmed_ids.insert(message.id.as_str());
            if let Some(scope) = scope
                && let Some(items) = placements.next()
            {
                panel = panel.children(
                    items
                        .into_iter()
                        .filter_map(|notice| transcript_notice::Row::new(scope, notice)),
                );
            }
            let selector = format!("transcript-{}-{}", messages.revision, message.id);
            let mut row = div()
                .scene_probe(&format!("transcript-message-{}", message.id))
                .debug_selector(|| selector)
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .min_w_0()
                .when(message.from_user, |row| row.items_end());
            let scoper = Scoper::new(interaction, message.id.clone());
            if message.from_user {
                let mut bubble = user_bubble_shell(&message.id, palette);
                for block in crate::view::transcript_blocks(message, presentation) {
                    if let crate::view::TranscriptBlock::Text { index, text } = block {
                        let id = format!("transcript-{}-{}-{index}", messages.revision, message.id);
                        let (markdown, links) = crate::reasoning_markdown::plain_text_links(&text);
                        let key = index.to_string();
                        bubble = bubble.child(TranscriptText {
                            id: id.into(),
                            scope: Some(scoper.scope(&key, &key, text.clone(), None)),
                            text: text.into(),
                            markdown,
                            links,
                        });
                    }
                }
                if let Some(session) = &state.chat.session {
                    for part in &message.parts {
                        if let ui::MessagePart::Attachment { name, digest, .. } = part {
                            if !state.attachment.as_ref().is_some_and(|item| item.pending) {
                                let label =
                                    format!("Save attachment: {}", crate::view::safe_text(name));
                                let button_id = format!("save-{}-{digest}", message.id);
                                if let Some(revision) = actionable_revision {
                                    let action = save_attachment.clone();
                                    let session_id = session.id.clone();
                                    let message_id = message.id.clone();
                                    let digest = digest.clone();
                                    bubble = bubble.child(action_button(
                                        button_id,
                                        label.clone(),
                                        label,
                                        None,
                                        Rc::new(move || {
                                            action(
                                                revision,
                                                session_id.clone(),
                                                message_id.clone(),
                                                digest.clone(),
                                            )
                                        }),
                                    ));
                                } else {
                                    bubble = bubble.child(disabled_button(
                                        button_id,
                                        &label,
                                        label.clone(),
                                    ));
                                }
                            }
                            if let Some(item) = state.attachment.as_ref().filter(|item| {
                                item.message_id == message.id && item.digest == *digest
                            }) {
                                bubble = bubble.child(item.notice.clone());
                                if item.pending {
                                    let cancel = submit.clone();
                                    bubble = bubble.child(action_button(
                                        "cancel-attachment".into(),
                                        "Cancel attachment save".into(),
                                        "Cancel attachment save".into(),
                                        None,
                                        Rc::new(move || cancel(Intent::CancelAttachment)),
                                    ));
                                }
                            }
                        }
                    }
                }
                row = row
                    .child(
                        bubble
                            .id(format!("bubble-{}", message.id))
                            .on_click(bubble_click(interaction, message.id.clone())),
                    )
                    .child(delivery_status_view(
                        &message.id,
                        message.delivery,
                        palette,
                        animate,
                    ));
            } else {
                row = row.child(crate::view::safe_text(&message.author));
                for block in crate::view::transcript_blocks(message, presentation) {
                    use crate::view::TranscriptBlock;
                    match block {
                        TranscriptBlock::Text { index, text } => {
                            let id =
                                format!("transcript-{}-{}-{index}", messages.revision, message.id);
                            row = row.child(scoped_markdown(
                                &id,
                                &text,
                                presentation.theme,
                                "Assistant table",
                                Some(&scoper.nested(&index.to_string())),
                            ));
                        }
                        TranscriptBlock::Reasoning {
                            index,
                            text,
                            seconds,
                        } => {
                            let label = if message.streaming {
                                "Thinking"
                            } else {
                                "Thought"
                            };
                            row = row.child(TranscriptDisclosure {
                                id: format!("reasoning-{session_key}-{}-{index}", message.id)
                                    .into(),
                                summary: seconds.map_or_else(
                                    || label.into(),
                                    |seconds| format!("{label} · {seconds}s"),
                                ),
                                sections: vec![Section::Markdown(text)],
                                reasoning: true,
                                theme: presentation.theme,
                                initially_open: presentation.thinking,
                                scoper: Some(scoper.nested(&format!("r{index}"))),
                            });
                        }
                        TranscriptBlock::Tools {
                            index,
                            summary,
                            items,
                            ..
                        } => {
                            row = row.child(TranscriptDisclosure {
                                id: format!("tools-{session_key}-{}-{index}", message.id).into(),
                                summary,
                                sections: tool_sections(&items),
                                reasoning: false,
                                theme: presentation.theme,
                                initially_open: false,
                                scoper: Some(scoper.nested(&format!("t{index}"))),
                            });
                        }
                    }
                }
            }
            if let Some(captured) = captured {
                for (index, group) in captured
                    .groups
                    .iter()
                    .filter(|group| group.message == message.id)
                    .enumerate()
                {
                    let path = crate::view::safe_text(&group.path);
                    let summary = format!(
                        "Captured changes · {path} · {} · +{} −{}",
                        crate::view::safe_text(&group.status),
                        group.additions,
                        group.deletions,
                    );
                    let evidence: Vec<String> = group
                        .files
                        .iter()
                        .map(|file| {
                            let path = crate::view::safe_text(&file.path);
                            match &file.patch {
                                Some(patch) => format!("{path}\n{}", crate::view::safe_text(patch)),
                                None => format!("{path} · patch unavailable"),
                            }
                        })
                        .collect();
                    row = row.child(TranscriptDisclosure {
                        id: format!(
                            "captured-origin-{}-{}-{index}",
                            captured.owner.session, message.id,
                        )
                        .into(),
                        summary,
                        sections: evidence.into_iter().map(Section::Plain).collect(),
                        reasoning: false,
                        theme: presentation.theme,
                        initially_open: false,
                        scoper: Some(scoper.nested(&format!("c{index}"))),
                    });
                }
            }
            panel = panel.child(
                row.id(format!("message-{}", message.id))
                    .when(!message.from_user, |row| {
                        row.on_click(bubble_click(interaction, message.id.clone()))
                    }),
            );
        }
        if captured.is_some_and(|data| data.partial) {
            panel = panel.child("Only the first three pages of captured change groups are shown.");
        } else if matches!(state.chat.captured_origins, Read::Failed(_)) {
            panel = panel.child("Captured changes are unavailable.");
        }
        if let Some(scope) = scope
            && let Some(items) = placements.next()
        {
            panel = panel.children(
                items
                    .into_iter()
                    .filter_map(|notice| transcript_notice::Row::new(scope, notice)),
            );
        }
        if let Some(ui::TranscriptHistory {
            notices: Read::Failed(error),
            ..
        }) = history
        {
            panel = panel.child(crate::view::safe_text(error));
        }
    }
    for item in &state.chat.outbox {
        if confirmed_ids.contains(item.id.as_str()) {
            continue;
        }
        let selector = format!("transcript-outbox-{}", item.id);
        let text_id = format!("transcript-outbox-{}-0", item.id);
        let safe = crate::view::safe_text(&item.text);
        let (markdown, links) = crate::reasoning_markdown::plain_text_links(&safe);
        let scope = Scoper::new(interaction, format!("outbox-{}", item.id)).scope(
            "0",
            "0",
            safe.clone(),
            None,
        );
        let bubble = user_bubble_shell(&item.id, palette)
            .child(TranscriptText {
                id: text_id.into(),
                scope: Some(scope),
                text: safe.into(),
                markdown,
                links,
            })
            .id(format!("bubble-{}", item.id))
            .on_click(bubble_click(interaction, item.id.clone()));
        panel = panel.child(
            div()
                .scene_probe(&format!("transcript-message-{}", item.id))
                .debug_selector(move || selector.clone())
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .min_w_0()
                .items_end()
                .child(bubble)
                .child(delivery_status_view(
                    &item.id,
                    item.status,
                    palette,
                    animate,
                )),
        );
    }
    panel.child(tracker(interaction))
}

fn tool_sections(items: &[crate::view::ToolItem]) -> Vec<Section> {
    let json = crate::reasoning_markdown::language_label("json");
    let mut sections = Vec::new();
    for item in items {
        if items.len() > 1 {
            let mut header = format!("{} ({}) · {}", item.display_name, item.status, item.source);
            if let Some(duration) = &item.duration {
                header.push_str(&format!(" · {duration}"));
            }
            sections.push(Section::Plain(header));
        }
        if let Some(input) = &item.input {
            sections.push(Section::Plain("Arguments".into()));
            sections.push(Section::Code {
                language: json,
                text: input.clone(),
            });
        }
        if let Some(output) = &item.output {
            sections.push(Section::Plain(output.clone()));
        }
        if let Some(structured) = &item.structured {
            sections.push(Section::Plain("Structured result".into()));
            sections.push(Section::Code {
                language: json,
                text: structured.clone(),
            });
        }
        if let Some(error) = &item.error {
            sections.push(Section::Plain(match &error.kind {
                Some(kind) => format!("Error ({kind}): {}", error.message),
                None => format!("Error: {}", error.message),
            }));
        }
    }
    sections
}

enum Section {
    Markdown(String),
    Plain(String),
    Code {
        language: &'static str,
        text: String,
    },
}

#[derive(IntoElement)]
struct TranscriptDisclosure {
    id: SharedString,
    summary: String,
    sections: Vec<Section>,
    reasoning: bool,
    theme: &'static str,
    initially_open: bool,
    scoper: Option<Scoper>,
}

impl RenderOnce for TranscriptDisclosure {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(
            format!("{}-{}", self.id, self.initially_open),
            cx,
            |_, _| self.initially_open,
        );
        let open = *state.read(cx);
        let keyboard = state.clone();
        let pointer = state.clone();
        let summary_id = format!("{}-summary", self.id);
        let evidence_id = format!("{}-evidence", self.id);
        let mut row = div()
            .id(self.id.clone())
            .flex()
            .flex_col()
            .min_w_0()
            .gap_1()
            .child(
                div()
                    .id("tool-summary")
                    .debug_selector(|| summary_id)
                    .role(Role::Button)
                    .aria_label(self.summary.clone())
                    .aria_expanded(open)
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .px_2()
                    .py_1()
                    .focus_visible(|style| style.underline())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .when(self.reasoning, |row| row.child(reasoning_icon()))
                            .child(format!("{} {}", if open { "▾" } else { "▸" }, self.summary)),
                    )
                    .on_key_down(move |event, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            keyboard.update(cx, |open, cx| {
                                *open = !*open;
                                cx.notify();
                            });
                            cx.stop_propagation();
                        }
                    })
                    .on_click(move |_, _, cx| {
                        pointer.update(cx, |open, cx| {
                            *open = !*open;
                            cx.notify();
                        });
                        cx.stop_propagation();
                    }),
            );
        if open {
            row = row.child(
                div()
                    .debug_selector(|| evidence_id)
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap_2()
                    .px_2()
                    .children(
                        self.sections
                            .into_iter()
                            .enumerate()
                            .map(|(index, section)| {
                                let id = format!("{}-evidence-{index}", self.id);
                                let scoper = self
                                    .scoper
                                    .as_ref()
                                    .map(|scoper| scoper.nested(&index.to_string()));
                                match section {
                                    Section::Markdown(text) => scoped_markdown(
                                        &id,
                                        &text,
                                        self.theme,
                                        "Reasoning table",
                                        scoper.as_ref(),
                                    )
                                    .into_any_element(),
                                    Section::Plain(text) => {
                                        let (markdown, links) =
                                            crate::reasoning_markdown::plain_text_links(&text);
                                        TranscriptText {
                                            id: id.into(),
                                            scope: scoper.map(|scoper| {
                                                scoper.scope("0", "0", text.clone(), None)
                                            }),
                                            text: text.into(),
                                            markdown,
                                            links,
                                        }
                                        .into_any_element()
                                    }
                                    Section::Code { language, text } => ReasoningCode {
                                        id: id.into(),
                                        language,
                                        theme: self.theme,
                                        scope: scoper.map(|scoper| {
                                            scoper.scope("0", "0", fenced(language, &text), None)
                                        }),
                                        text: text.into(),
                                    }
                                    .into_any_element(),
                                }
                            }),
                    ),
            );
        }
        row
    }
}

fn reasoning_icon() -> impl IntoElement {
    gpui::canvas(
        |bounds, _, _| bounds.origin,
        |_, origin, window, _| {
            let color = window.text_style().color;
            for (x, y, radius, neck) in [(10.5, 9.75, 6., 1.8), (17., 17.75, 2.5, 0.8)] {
                let point = |x: f32, y: f32| {
                    gpui::point(origin.x + px(x * 2. / 3.), origin.y + px(y * 2. / 3.))
                };
                let mut path = gpui::PathBuilder::stroke(px(1.6 * 2. / 3.));
                path.move_to(point(x, y - radius));
                for (a, b) in [
                    (x + neck, y - neck),
                    (x + radius, y),
                    (x + neck, y + neck),
                    (x, y + radius),
                    (x - neck, y + neck),
                    (x - radius, y),
                    (x - neck, y - neck),
                ] {
                    path.line_to(point(a, b));
                }
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
        },
    )
    .size(px(16.))
    .flex_none()
}

fn markdown_evidence(
    id: &str,
    source: &str,
    theme: &'static str,
    table_label: &'static str,
) -> Div {
    scoped_markdown(id, source, theme, table_label, None)
}

fn fenced(language: &str, text: &str) -> String {
    format!("```{}\n{text}\n```", language.to_ascii_lowercase())
}

fn scoped_markdown(
    id: &str,
    source: &str,
    theme: &'static str,
    table_label: &'static str,
    scoper: Option<&Scoper>,
) -> Div {
    use crate::reasoning_markdown::{Block, canonical_source};

    let mut body = div().flex().flex_col().min_w_0().gap_2();
    for (index, block) in crate::reasoning_markdown::parse(source)
        .into_iter()
        .enumerate()
    {
        let id = format!("{id}-{index}");
        let local = index.to_string();
        body = body.child(match block {
            Block::Text {
                text,
                spans,
                links,
                quote_depth,
                heading_level,
                source: range,
            } => {
                let canonical = canonical_source(source, &range, quote_depth, &text);
                let content = TranscriptText {
                    id: id.into(),
                    text: text.into(),
                    markdown: spans,
                    links,
                    scope: scoper.map(|scoper| scoper.scope(&local, &local, canonical, None)),
                };
                quoted_reasoning_block(
                    quote_depth,
                    div()
                        .min_w_0()
                        .when_some(heading_level, |heading, level| {
                            heading.text_size(px(match level {
                                1 => 17.,
                                2 => 15.,
                                _ => 13.,
                            }))
                        })
                        .child(content),
                )
            }
            Block::Rule { quote_depth } => {
                quoted_reasoning_block(quote_depth, div().h(px(1.)).w_full().bg(rgb(0x888888)))
            }
            Block::Table {
                quote_depth,
                alignment,
                header,
                rows,
                source: range,
            } => {
                let canonical = canonical_source(source, &range, quote_depth, "");
                quoted_reasoning_block(
                    quote_depth,
                    reasoning_table(
                        &id,
                        &alignment,
                        header,
                        rows,
                        table_label,
                        scoper.map(|scoper| (scoper, local.as_str(), canonical.as_str())),
                    ),
                )
            }
            Block::Code {
                language,
                text,
                quote_depth,
                source: range,
            } => {
                let canonical = canonical_source(source, &range, quote_depth, &text);
                quoted_reasoning_block(
                    quote_depth,
                    ReasoningCode {
                        id: id.into(),
                        language: crate::reasoning_markdown::language_label(&language),
                        theme,
                        text: text.into(),
                        scope: scoper.map(|scoper| scoper.scope(&local, &local, canonical, None)),
                    },
                )
            }
        });
    }
    body
}

fn quoted_reasoning_block(depth: usize, content: impl IntoElement) -> AnyElement {
    if depth == 0 {
        return content.into_any_element();
    }
    let mut block = div()
        .flex()
        .min_w_0()
        .child(div().flex_1().min_w_0().child(content));
    for _ in 0..depth {
        block = div()
            .flex()
            .min_w_0()
            .pl_2()
            .border_l_2()
            .border_color(rgb(0x888888))
            .child(block);
    }
    block.into_any_element()
}

fn reasoning_table(
    id: &str,
    alignment: &[crate::reasoning_markdown::Alignment],
    header: Vec<crate::reasoning_markdown::Text>,
    rows: Vec<Vec<crate::reasoning_markdown::Text>>,
    label: &'static str,
    scope: Option<(&Scoper, &str, &str)>,
) -> impl IntoElement {
    use crate::reasoning_markdown::Alignment;
    let table = div()
        .id(id.to_owned())
        .debug_selector(|| label.to_owned())
        .role(Role::Table)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .w_full()
        .min_w_0()
        .flex()
        .overflow_x_scroll();
    let mut content = div()
        .flex()
        .flex_col()
        .flex_none()
        .min_w(px(132. * alignment.len() as f32));
    for (row, cells) in std::iter::once(header).chain(rows).enumerate() {
        let mut line = div()
            .id(format!("{id}-row-{row}"))
            .role(Role::Row)
            .flex()
            .items_stretch();
        for (column, cell) in cells.into_iter().enumerate() {
            line = line.child(
                div()
                    .id(format!("{id}-cell-{row}-{column}"))
                    .role(if row == 0 {
                        Role::ColumnHeader
                    } else {
                        Role::Cell
                    })
                    .w(px(132.))
                    .flex_none()
                    .flex()
                    .items_start()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(rgb(0x888888))
                    .when(alignment.get(column) == Some(&Alignment::Center), |cell| {
                        cell.justify_center()
                    })
                    .when(alignment.get(column) == Some(&Alignment::Right), |cell| {
                        cell.justify_end()
                    })
                    .child(TranscriptText {
                        id: format!("{id}-{row}-{column}").into(),
                        scope: scope.map(|(scoper, local, markdown)| {
                            scoper.scope(
                                &format!("{local}/{row}/{column}"),
                                local,
                                markdown.to_owned(),
                                Some((row, column)),
                            )
                        }),
                        text: cell.value.into(),
                        markdown: cell.spans,
                        links: cell.links,
                    }),
            );
        }
        content = content.child(line);
    }
    table.child(content)
}

#[derive(IntoElement)]
struct ReasoningCode {
    id: SharedString,
    language: &'static str,
    theme: &'static str,
    text: SharedString,
    scope: Option<Scope>,
}

struct ReasoningCodeState {
    viewport_focus: FocusHandle,
    scroll: ScrollHandle,
    wrapped: bool,
    copy_sequence: u64,
    receipt: Option<(SharedString, bool)>,
}

impl RenderOnce for ReasoningCode {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(format!("{}-controls", self.id), cx, |_, cx| {
            ReasoningCodeState {
                viewport_focus: cx.focus_handle().tab_stop(true),
                scroll: ScrollHandle::new(),
                wrapped: false,
                copy_sequence: 0,
                receipt: None,
            }
        });
        let controls = state.read(cx);
        let wrapped = controls.wrapped;
        let viewport_focus = controls.viewport_focus.clone();
        let scroll = controls.scroll.clone();
        let copy_label = match &controls.receipt {
            Some((content, true)) if content == &self.text => "Copied",
            Some((content, false)) if content == &self.text => "Copy failed",
            _ => "Copy code",
        };
        let system_dark = matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        );
        let palette = crate::presentation::shell_palette(self.theme, system_dark);
        let markdown = crate::reasoning_syntax::styled_spans(self.language, &self.text, &palette);
        let wrap_state = state.clone();
        let clipboard = self.text.clone();
        let code_region = format!("{}-code", self.id);
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap_1()
            .child(
                div().flex().flex_wrap().items_center().gap_2().child(self.language)
                    .child(action_button_with_context(
                        format!("{}-wrap", self.id), "Wrap lines", "Wrap lines".into(), Some(wrapped),
                        Rc::new(move |cx| wrap_state.update(cx, |state, cx| {
                            state.wrapped = !state.wrapped;
                            cx.notify();
                        })),
                    ))
                    .child(action_button_with_context(
                        format!("{}-copy", self.id), copy_label, copy_label.into(), None,
                        Rc::new(move |cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(clipboard.to_string()));
                            let copied = cx.read_from_clipboard().is_some_and(|item| {
                                matches!(item.entries(), [gpui::ClipboardEntry::String(entry)] if entry.text().as_str() == &*clipboard)
                            });
                            let sequence = state.update(cx, |state, cx| {
                                state.copy_sequence = state.copy_sequence.wrapping_add(1);
                                state.receipt = Some((clipboard.clone(), copied));
                                cx.notify();
                                state.copy_sequence
                            });
                            if copied {
                                let state = state.downgrade();
                                cx.spawn(async move |cx| {
                                    cx.background_executor().timer(std::time::Duration::from_millis(1600)).await;
                                    let _ = state.update(cx, |state, cx| {
                                        if state.copy_sequence == sequence {
                                            state.receipt = None;
                                            cx.notify();
                                        }
                                    });
                                }).detach();
                            }
                        }),
                    )),
            )
            .child(
                div().debug_selector(|| code_region.clone()).id(code_region)
                    .w_full().flex().min_w_0()
                    .track_focus(&viewport_focus)
                    .focus_visible(|body| body.underline())
                    .when(!wrapped, |body| body.overflow_x_scroll().track_scroll(&scroll))
                    .on_key_down(move |event, window, cx| {
                        if wrapped || !viewport_focus.is_focused(window)
                            || event.keystroke.modifiers != gpui::Modifiers::default()
                        {
                            return;
                        }
                        let mut offset = scroll.offset();
                        let Some(target) = crate::reasoning_markdown::code_scroll_target(
                            &event.keystroke.key,
                            offset.x.into(),
                            scroll.max_offset().x.into(),
                        ) else {
                            return;
                        };
                        offset.x = px(target);
                        scroll.set_offset(offset);
                        window.refresh();
                        cx.stop_propagation();
                    })
                    .child(
                        div().font_family("JetBrains Mono")
                            .when(!wrapped, |text| text.flex_none().whitespace_nowrap())
                            .when(wrapped, |text| text.flex_1().min_w_0().whitespace_normal())
                            .child(TranscriptText { id: self.id, scope: self.scope, text: self.text, markdown, links: Vec::new() }),
                    ),
            )
    }
}

#[cfg(test)]
mod conversation_layout_tests {
    use super::*;
    use gpui::{Context, MouseButton, TestAppContext, px, size};

    #[gpui::test]
    fn load_older_button_emits_the_resident_owner_and_cursor(cx: &mut TestAppContext) {
        struct Fixture {
            state: ui::State,
            actions: Rc<std::cell::RefCell<Vec<Intent>>>,
            interaction: TranscriptUi,
        }
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let actions = self.actions.clone();
                div().size_full().flex().child(transcript(
                    &self.state,
                    Default::default(),
                    crate::presentation::shell_palette("dark", true),
                    false,
                    Rc::new(move |intent| actions.borrow_mut().push(intent)),
                    Rc::new(|_, _, _, _| {}),
                    &self.interaction,
                ))
            }
        }
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_fixture".into());
        state.chat.transcript = ui::Read::Ready(ui::AtRevision {
            revision: 4,
            value: vec![],
        });
        state.chat.transcript_pages = Some(ui::TranscriptPages {
            revision: 4,
            generation: 0,
            loading: false,
            error: None,
            prepend: 0,
            page: crate::workspace::transcript_paging::Page {
                session: "ses_fixture".into(),
                epoch: "epoch".into(),
                watermark: Some(3),
                before: Some("cursor".into()),
                messages: vec![],
                head: None,
            },
        });
        let actions = Rc::new(std::cell::RefCell::new(Vec::new()));
        let output = actions.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Fixture {
            state,
            actions: output,
            interaction: TranscriptUi::default(),
        });
        let button = cx.debug_bounds("more-transcript").unwrap();
        cx.simulate_click(button.center(), Default::default());
        assert!(
            matches!(&actions.borrow()[..], [Intent::MoreTranscript { revision: 4, session_id, cursor }] if session_id == "ses_fixture" && cursor == "cursor")
        );
    }

    #[gpui::test]
    fn dragging_past_the_bottom_edge_scrolls_the_transcript_and_extends_the_selection(
        cx: &mut TestAppContext,
    ) {
        struct Fixture {
            state: ui::State,
            interaction: TranscriptUi,
        }
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().flex().child(transcript(
                    &self.state,
                    Default::default(),
                    crate::presentation::shell_palette("dark", true),
                    false,
                    Rc::new(|_| {}),
                    Rc::new(|_, _, _, _| {}),
                    &self.interaction,
                ))
            }
        }
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "test".into(),
            pid: 1,
        };
        state.chat.transcript = ui::Read::Ready(ui::AtRevision {
            revision: 4,
            value: (0..60)
                .map(|index| ui::Message {
                    id: format!("msg_{index}"),
                    created: index,
                    streaming: false,
                    author: "You".into(),
                    text: format!("line {index}"),
                    from_user: true,
                    delivery: ui::DeliveryStatus::Sent,
                    parts: vec![],
                })
                .collect(),
        });
        let interaction = TranscriptUi::default();
        let shared = interaction.clone();
        let background = cx.clone();
        let (_, window) = cx.add_window_view(move |_, _| Fixture { state, interaction });
        window.simulate_resize(size(px(600.), px(300.)));
        let first = window.debug_bounds("transcript-4-msg_0-0").unwrap();
        window.simulate_mouse_down(
            gpui::point(first.origin.x + px(2.), first.center().y),
            MouseButton::Left,
            Default::default(),
        );
        let edge = gpui::point(first.origin.x + px(40.), px(296.));
        window.simulate_mouse_move(edge, MouseButton::Left, Default::default());
        for _ in 0..12 {
            background
                .executor()
                .advance_clock(Duration::from_millis(20));
            window.run_until_parked();
        }
        window.simulate_mouse_up(edge, MouseButton::Left, Default::default());
        assert!(shared.scroll().offset().y < px(0.));
        let copied = shared.selected_markdown().unwrap();
        assert!(copied.starts_with("line 0\n\nline 1\n\n"));
        assert!(
            copied
                .lines()
                .filter(|line| line.starts_with("line "))
                .count()
                > 5
        );
    }

    #[gpui::test]
    fn quoted_reasoning_fences_are_inset_and_copy_exact_code(cx: &mut TestAppContext) {
        struct Fixture;
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(markdown_evidence(
                        "quoted",
                        ">> ```js\n>>   const x = 1;\n>> ```",
                        "dark",
                        "Reasoning table",
                    ))
                    .child(markdown_evidence(
                        "plain",
                        "```js\n  const x = 1;\n```",
                        "dark",
                        "Reasoning table",
                    ))
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| Fixture);
        cx.simulate_resize(size(px(320.), px(600.)));
        let quoted = cx.debug_bounds("quoted-0-code").unwrap();
        let plain = cx.debug_bounds("plain-0-code").unwrap();
        assert!(quoted.origin.x > plain.origin.x);
        let copy = cx.debug_bounds("quoted-0-copy").unwrap();
        cx.simulate_click(copy.center(), Default::default());
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some("  const x = 1;".into())
        );
    }

    #[gpui::test]
    fn reasoning_safe_links_activate_in_tab_order(cx: &mut TestAppContext) {
        struct Fixture;
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                markdown_evidence(
                    "links",
                    "[🧪 source](https://example.test/a) [unsafe](javascript:alert) [✉ mail](mailto:user@example.test)",
                    "dark",
                    "Reasoning table",
                )
            }
        }
        let platform = cx.clone();
        let (_, cx) = cx.add_window_view(|_, _| Fixture);
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("cmd-enter");
        assert_eq!(platform.opened_url(), None);
        cx.simulate_keystrokes("enter");
        assert_eq!(
            platform.opened_url().as_deref(),
            Some("https://example.test/a")
        );
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        assert_eq!(
            platform.opened_url().as_deref(),
            Some("mailto:user@example.test")
        );
    }

    #[gpui::test]
    fn reasoning_disclosure_opens_from_keyboard_and_closes_with_pointer(cx: &mut TestAppContext) {
        struct Fixture;
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let fixture: serde_json::Value = serde_json::from_str(include_str!(
                    "../tests/fixtures/reasoning-markdown-journey.json"
                ))
                .unwrap();
                TranscriptDisclosure {
                    id: "reasoning-fixture".into(),
                    summary: "Thinking".into(),
                    sections: vec![Section::Markdown(
                        fixture["source"].as_str().unwrap().into(),
                    )],
                    reasoning: true,
                    theme: "dark",
                    initially_open: false,
                    scoper: None,
                }
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| Fixture);
        let summary = cx.debug_bounds("reasoning-fixture-summary").unwrap();
        assert!(cx.debug_bounds("reasoning-fixture-evidence").is_none());
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        assert!(cx.debug_bounds("reasoning-fixture-evidence").is_some());
        assert!(
            cx.debug_bounds("reasoning-fixture-evidence-0-4-copy")
                .is_some()
        );
        cx.simulate_click(summary.center(), Default::default());
        assert!(cx.debug_bounds("reasoning-fixture-evidence").is_none());
    }

    #[gpui::test]
    fn reasoning_code_wrap_reflows_one_block_and_copies_the_unchanged_source(
        cx: &mut TestAppContext,
    ) {
        struct Fixture(SharedString);

        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .children(["first", "second"].map(|id| ReasoningCode {
                        id: id.into(),
                        language: "TypeScript",
                        theme: "dark",
                        text: self.0.clone(),
                        scope: None,
                    }))
            }
        }

        let text = format!(
            "const answer: number = 42 // {}\n\nfunction cursor() {{\n  return \"retained\"\n}}",
            "retained".repeat(18)
        );
        let source = text.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Fixture(source.into()));
        cx.simulate_resize(size(px(320.), px(600.)));
        let first = cx.debug_bounds("first-code").unwrap();
        let second = cx.debug_bounds("second-code").unwrap();
        let first_text_x = cx.debug_bounds("first").unwrap().origin.x;
        let second_text_x = cx.debug_bounds("second").unwrap().origin.x;
        cx.update(|window, cx| {
            for _ in 0..3 {
                window.focus_next(cx);
            }
        });
        cx.simulate_keystrokes("right");
        assert!(cx.debug_bounds("first").unwrap().origin.x < first_text_x);
        assert_eq!(cx.debug_bounds("second").unwrap().origin.x, second_text_x);
        cx.simulate_keystrokes("home");
        assert_eq!(cx.debug_bounds("first").unwrap().origin.x, first_text_x);
        let wrap = cx.debug_bounds("first-wrap").unwrap();
        cx.simulate_click(wrap.center(), Default::default());
        assert!(cx.debug_bounds("first-code").unwrap().size.height > first.size.height);
        assert_eq!(
            cx.debug_bounds("second-code").unwrap().size.height,
            second.size.height
        );
        let copy = cx.debug_bounds("first-copy").unwrap();
        cx.simulate_click(copy.center(), Default::default());
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|value| value.text())),
            Some(text),
        );
    }

    #[gpui::test]
    fn composer_and_transcript_share_the_conversation_gutters(cx: &mut TestAppContext) {
        struct Fixture(TranscriptUi);
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                chat(
                    &ui::State::default(),
                    Default::default(),
                    crate::presentation::shell_palette("dark", true),
                    false,
                    Rc::new(|_| {}),
                    Rc::new(|_, _, _, _| {}),
                    Rc::new(|_| {}),
                    div()
                        .debug_selector(|| "fixture-composer".into())
                        .w_full()
                        .h(px(44.))
                        .into_any_element(),
                    &self.0,
                )
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| Fixture(TranscriptUi::default()));
        for (viewport, expected) in [(632., 562.), (812., 742.), (469., 399.), (1094., 1024.)] {
            cx.simulate_resize(size(px(viewport), px(500.)));
            let reading = cx.debug_bounds("conversation-track").unwrap();
            let composer = cx.debug_bounds("fixture-composer").unwrap();
            assert_eq!(reading.left(), px(32.));
            assert_eq!(reading.size.width, px(expected));
            assert_eq!(reading.left(), composer.left());
            assert_eq!(reading.right(), composer.right());
        }
    }
}
