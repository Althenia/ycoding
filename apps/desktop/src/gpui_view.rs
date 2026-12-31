use std::{rc::Rc, time::Duration};

use gpui::{
    AnimationExt as _, AnyElement, App, ClipboardItem, Div, ElementId, FocusHandle, Role,
    ScrollHandle, SharedString, Stateful, Toggled, Window, div, prelude::*, px, rgb,
};

use crate::presentation::tokens;
use crate::ui::{self, Intent, PendingDelivery, PendingInputAction, Read};
mod artifact_viewer;
pub(crate) use artifact_viewer::image_format;
mod composition;
mod desk;
pub mod intelligent;
mod project_page;
mod team_page;
mod transcript_focus;
mod transcript_notice;
mod transcript_selection;
mod usage_page;
mod video;
pub(crate) use usage_page::HostRail;
mod workspace_page;
pub use crate::view::RailFilter;
pub use crate::view::RequestKey;
pub(crate) use desk::page_title;

thread_local! {
    static SPOKEN: std::cell::RefCell<std::collections::HashMap<gpui::SharedString, u32>> =
        std::cell::RefCell::default();
}

pub(crate) fn begin_spoken_frame() {
    SPOKEN.with_borrow_mut(std::collections::HashMap::clear);
}

fn spoken_id(name: &gpui::SharedString) -> gpui::SharedString {
    let key = match name.char_indices().nth(128) {
        Some((end, _)) => format!("{}…{}", &name[..end], name.len()).into(),
        None => name.clone(),
    };
    let seen = SPOKEN.with_borrow_mut(|seen| {
        let count = seen.entry(key.clone()).or_default();
        *count += 1;
        *count
    });
    format!("spoken-{seen}-{key}").into()
}

pub(crate) fn spoken(
    role: Role,
    name: impl Into<gpui::SharedString>,
    shown: impl Into<gpui::SharedString>,
) -> gpui::Stateful<Div> {
    named(gpui::div(), role, name).child(shown.into())
}

pub(crate) fn says(
    element: Div,
    role: Role,
    text: impl Into<gpui::SharedString>,
) -> gpui::Stateful<Div> {
    let text = text.into();
    named(element, role, text.clone()).child(text)
}

pub(crate) fn named(
    element: Div,
    role: Role,
    name: impl Into<gpui::SharedString>,
) -> gpui::Stateful<Div> {
    let name = name.into();
    let id = spoken_id(&name);
    #[cfg(test)]
    spoken_log::record(&id);
    element.id(id).role(role).aria_label(name)
}

pub(crate) fn said(text: impl Into<gpui::SharedString>) -> gpui::SharedString {
    let text = text.into();
    #[cfg(test)]
    spoken_log::record(&format!("said-{text}").into());
    text
}
pub(crate) use transcript_focus::history_gap;
pub use transcript_focus::{focus_sheet, gate_decision, live_activity, running_tool};
pub(crate) use transcript_notice::reading as transcript_reading;
pub use transcript_selection::TranscriptUi;
use transcript_selection::{
    Queued, Scope, Scoper, TranscriptText, copy_button, feedback_view, queued_actions, tracker,
};
pub use workspace_page::WorkspaceActions;

thread_local! {
    static FRAME: std::cell::Cell<Option<(crate::presentation::ShellPalette, bool)>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn begin_frame(palette: crate::presentation::ShellPalette, animate: bool) {
    FRAME.set(Some((palette, animate)));
}

pub(crate) fn frame_palette() -> crate::presentation::ShellPalette {
    FRAME.get().map_or_else(
        || crate::presentation::shell_palette("dark", true),
        |frame| frame.0,
    )
}

pub(crate) fn frame_motion() -> bool {
    FRAME.get().is_some_and(|frame| frame.1)
}

pub(crate) trait SceneProbe: ParentElement + Sized {
    #[cfg(test)]
    fn node_probe(self) -> Self {
        self.child(node_log::probe())
    }

    #[cfg(not(test))]
    fn node_probe(self) -> Self {
        self
    }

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

fn media_actions(controls: Vec<Stateful<Div>>) -> Div {
    let bar = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_1()
        .min_w_0()
        .min_h(px(tokens::CONTROL_SMALL));
    #[cfg(feature = "visual-fixture")]
    let bar = bar.when(crate::gpui_host::visual_fixture::probing(), |bar| {
        let ids = controls.iter().map(gpui::Element::id).collect::<Vec<_>>();
        bar.on_children_prepainted(move |children, _, _| {
            for (id, bounds) in ids.iter().zip(children) {
                if let Some(ElementId::Name(name)) = id {
                    crate::gpui_host::visual_fixture::record(name, bounds);
                }
            }
        })
    });
    bar.children(controls)
}

pub(crate) fn branch_text(
    state: &ui::State,
    session: &str,
    revision: Option<u64>,
    submit: &Rc<dyn Fn(Intent)>,
) -> String {
    match state.branches.get(session) {
        Some(ui::Branch::Known(branch)) => crate::view::safe_text(branch),
        Some(ui::Branch::Unknown) => "Unknown".into(),
        Some(ui::Branch::Reading) => "Reading\u{2026}".into(),
        None => match revision {
            Some(connection) => {
                submit(Intent::ReadBranch {
                    connection,
                    session: session.to_owned(),
                });
                "Reading\u{2026}".into()
            }
            None => "Unknown".into(),
        },
    }
}

pub(crate) fn action_button(
    id: String,
    text: String,
    label: String,
    pressed: Option<bool>,
    activate: Rc<dyn Fn()>,
) -> Stateful<Div> {
    action_button_with_body(id, text, label, pressed, activate)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComposerButton {
    Send,
    Stop,
}

impl ComposerButton {
    pub fn label(self) -> &'static str {
        match self {
            Self::Send => "Send prompt",
            Self::Stop => "Interrupt the running step",
        }
    }
}

pub fn composer_button(
    id: &str,
    action: ComposerButton,
    enabled: bool,
    palette: crate::presentation::ShellPalette,
    activate: Rc<dyn Fn()>,
) -> Stateful<Div> {
    use crate::gpui_host::icons::{self, Icon};
    let label = action.label();
    let (glyph, ink, fill) = match action {
        ComposerButton::Send => (Icon::ArrowUp, palette.on_accent, palette.accent_solid),
        ComposerButton::Stop => (Icon::Stop, palette.danger_ink, palette.sheet),
    };
    let button = if enabled {
        let glow = crate::gpui_host::shell::glow(palette);
        let lifted = glow.clone();
        let visual = div()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .size(px(tokens::SEND_SLOT))
            .rounded(px(tokens::SEND_RADIUS))
            .bg(rgb(fill))
            .id(format!("{id}-visual"))
            .group_hover(id.to_owned(), move |style| {
                style.top(px(-1.)).shadow(lifted.clone())
            })
            .group_active(id.to_owned(), |style| {
                style.size(px(tokens::SEND_SLOT * 0.96)).top(px(0.))
            })
            .child(icons::icon(glyph, tokens::ICON_ROW, ink));
        action_button_with_body(id.to_owned(), visual, label.to_owned(), None, activate)
            .group(id.to_owned())
            .active(|style| style.bg(gpui::transparent_black()))
            .focus_visible(move |style| style.shadow(glow.clone()))
    } else {
        div()
            .scene_probe(id)
            .debug_selector(|| id.to_owned())
            .id(id.to_owned())
            .role(Role::Button)
            .aria_label(format!("{label}, unavailable"))
            .child(icons::icon(glyph, tokens::ICON_ROW, palette.tertiary_ink))
    };
    button
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(tokens::SEND_SLOT))
        .p_0()
        .rounded(px(tokens::SEND_RADIUS))
        .tooltip(crate::gpui_host::icons::hint(label, palette))
}

pub(crate) fn disabled_button(id: String, text: &str, label: String) -> Stateful<Div> {
    div()
        .scene_probe(&id)
        .debug_selector(|| id.clone())
        .id(id)
        .role(Role::Button)
        .aria_label(format!("{label}, unavailable"))
        .px(px(tokens::RELATED))
        .py_1()
        .rounded(px(tokens::RADIUS_CONTROL))
        .text_color(rgb(frame_palette().tertiary_ink))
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
    let a11y = activate.clone();
    let palette = frame_palette();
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
        .focusable()
        .tab_stop(true)
        .px(px(tokens::RELATED))
        .py_1()
        .rounded(px(tokens::RADIUS_CONTROL))
        .when(pressed == Some(true), |button| {
            button
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .bg(rgb(palette.current))
                .shadow(crate::gpui_host::shell::selected_glow(palette))
                .text_color(rgb(palette.current_ink))
        })
        .cursor_pointer()
        .active(move |style| style.bg(rgb(palette.selected)).shadow(Vec::new()))
        .focus_visible(move |style| style.shadow(crate::gpui_host::shell::glow(palette)))
        .child(body)
        .node_probe()
        .on_a11y_action(gpui::AccessibleAction::Click, move |_, _, cx| {
            a11y(cx);
        })
        .on_key_down(move |event, _, cx| {
            if event.keystroke.key == "enter" || event.keystroke.key == "space" {
                keyboard(cx);
                cx.stop_propagation();
            }
        })
        .on_click(move |event, _, cx| {
            if !event.is_keyboard() {
                activate(cx);
            }
            cx.stop_propagation();
        })
}

pub fn connection_banner(
    state: &ui::State,
    palette: crate::presentation::ShellPalette,
    submit: Rc<dyn Fn(Intent)>,
) -> AnyElement {
    let panel = div()
        .id("connection-banner")
        .scene_probe("connection-banner")
        .debug_selector(|| "connection-banner".into())
        .role(Role::Group)
        .aria_label("Backend status");
    let Some(banner) = crate::view::connection_banner(
        &state.connection,
        state.preferences_error.as_deref(),
        state.settings.shared_endpoint.as_deref(),
    ) else {
        return panel.into_any_element();
    };
    let shake = format!("connection-shake-{}-{}", banner.title, banner.message);
    let mono = || div().font_family(crate::fonts::MONO_FAMILY);
    let detail = |id: &'static str, text: String| {
        mono()
            .id(id)
            .scene_probe(id)
            .debug_selector(move || id.into())
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(rgb(palette.secondary_ink))
            .role(Role::Label)
            .aria_label(said(text.clone()))
            .child(text)
    };
    let mut copy = div()
        .flex()
        .flex_col()
        .gap_1()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(tokens::LABEL.size))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(rgb(palette.danger_ink))
                .child(
                    div()
                        .flex_none()
                        .size(px(7.))
                        .rounded_full()
                        .bg(rgb(palette.danger_graphic)),
                )
                .child(spoken(
                    Role::Label,
                    banner.title.to_string(),
                    banner.title.to_uppercase(),
                )),
        )
        .child(
            div()
                .id("connection-error")
                .scene_probe("connection-error")
                .debug_selector(|| "connection-error".into())
                .role(Role::Alert)
                .aria_label(said(banner.message.to_string()))
                .text_size(px(14.))
                .line_height(px(20.))
                .text_color(rgb(palette.ink))
                .child(banner.message),
        );
    if let Some(endpoint) = banner.endpoint {
        copy = copy.child(detail("connection-endpoint", endpoint));
    }
    if let Some(message) = banner.own_backend {
        copy = copy.child(detail("connection-own-backend", message.to_owned()));
    }
    let actions = banner
        .actions
        .into_iter()
        .enumerate()
        .map(|(index, action)| {
            let submit = submit.clone();
            let primary = index == 0;
            action_button(
                format!("connection-{}", action.label()),
                action.label().into(),
                action.label().into(),
                None,
                Rc::new(move || submit(action.intent())),
            )
            .flex_none()
            .h(px(32.))
            .min_w(px(56.))
            .px_3()
            .py_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .text_size(px(13.))
            .text_color(rgb(palette.current_ink))
            .when(primary, |button| button.font_weight(gpui::FontWeight::BOLD))
            .hover(move |style| crate::gpui_host::shell::raise(style, palette))
            .focus_visible(move |style| style.shadow(crate::gpui_host::shell::glow(palette)))
        });
    let panel = panel
        .mt_3()
        .flex()
        .items_start()
        .gap_4()
        .px_4()
        .py_3()
        .rounded(px(10.))
        .bg(crate::gpui_host::shell::sheen(palette))
        .border_1()
        .border_color(rgb(palette.danger_graphic))
        .shadow(desk::raised(palette))
        .child(copy)
        .child(
            div()
                .id("connection-actions")
                .scene_probe("connection-actions")
                .debug_selector(|| "connection-actions".into())
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .children(actions),
        );
    crate::gpui_host::motion::feedback(
        panel,
        shake,
        crate::gpui_host::motion::Settle::Failure,
        palette,
        10.,
    )
}

pub(crate) const SHELL_INLINE_INSET: f32 = 16.;
const CONVERSATION_INLINE_GUTTER: f32 = 48.;
const CONVERSATION_SCROLL_CLEARANCE: f32 = 6.;
pub(crate) fn focus_width(viewport: f32) -> f32 {
    crate::presentation::reading_layout(viewport).0
}
pub(crate) const FOCUS_INSET: f32 =
    CONVERSATION_INLINE_GUTTER - SHELL_INLINE_INSET + CONVERSATION_SCROLL_CLEARANCE / 2.;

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
        .child(pending_inputs(state, palette, submit, interaction))
        .child(conversation_inset().child(composer))
}

pub(crate) fn delivery_status_view(
    id: &str,
    status: ui::DeliveryStatus,
    palette: crate::presentation::ShellPalette,
    animate: bool,
) -> AnyElement {
    let probe = format!("delivery-status-{id}");
    let (state, label) = match status {
        ui::DeliveryStatus::Sending => ("sending", "Sending"),
        ui::DeliveryStatus::Sent => ("sent", "Sent"),
        ui::DeliveryStatus::Read => ("read", "Read by YCoding"),
    };
    let selector = format!("delivery-{state}-{id}");
    let frame = div()
        .id(probe.clone())
        .scene_probe(&probe)
        .debug_selector(move || selector.clone())
        .role(Role::Status)
        .aria_label(label)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(DELIVERY_STATUS_SIZE));
    let mark = || {
        div()
            .flex()
            .items_center()
            .justify_center()
            .size(px(16.))
            .rounded_full()
            .text_size(px(12.))
    };
    match status {
        ui::DeliveryStatus::Sending => {
            let mut dots = div().flex().items_end().h(px(16.)).gap(px(3.));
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
            frame.child(dots).into_any_element()
        }
        ui::DeliveryStatus::Sent => frame
            .child(crate::gpui_host::motion::feedback(
                mark().text_color(rgb(palette.secondary_ink)).child("✓"),
                format!("delivery-landed-{id}"),
                crate::gpui_host::motion::Settle::Success,
                palette,
                8.,
            ))
            .into_any_element(),
        ui::DeliveryStatus::Read => frame
            .child(mark().text_color(rgb(palette.current_ink)).child("✓✓"))
            .into_any_element(),
    }
}

const DELIVERY_STATUS_SIZE: f32 = 24.;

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
        .px_4()
        .py_3()
        .rounded(px(12.))
        .bg(rgb(palette.current))
        .text_size(px(14.))
        .line_height(px(22.))
        .text_color(rgb(palette.ink))
}

pub fn workspace_catalog(
    state: &ui::State,
    submit: Rc<dyn Fn(Intent)>,
    rail: Option<AnyElement>,
    actions: WorkspaceActions,
    palette: crate::presentation::ShellPalette,
) -> AnyElement {
    workspace_page::Catalog {
        state: state.clone(),
        submit,
        rail,
        actions,
        palette,
    }
    .into_any_element()
}

pub fn workspace_rows(
    state: &ui::State,
    submit: Rc<dyn Fn(Intent)>,
    jump: Option<usize>,
    composer: Option<AnyElement>,
    open_request: Option<Rc<dyn Fn(RequestKey)>>,
    palette: crate::presentation::ShellPalette,
    animate: bool,
) -> AnyElement {
    if state.page == ui::Page::Usage {
        return usage_page::Page {
            state: ui::State {
                connection: state.connection.clone(),
                usage: state.usage.clone(),
                usage_query: state.usage_query.clone(),
                usage_error: state.usage_error.clone(),
                usage_clear_pending: state.usage_clear_pending,
                usage_retries: state.usage_retries.clone(),
                usage_clear_confirm: state.usage_clear_confirm.clone(),
                ..Default::default()
            },
            submit,
            palette,
            animate,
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
                jump,
                state: state.clone(),
                submit,
                palette,
                open_request,
            })
            .children(composer)
            .into_any_element();
    }
    if state.page == ui::Page::Workspaces {
        return workspace_catalog(state, submit, None, WorkspaceActions::default(), palette);
    }
    if state.page == ui::Page::Projects {
        return project_page::Page {
            jump: jump.and_then(project_page::project_screen_for_id),
            state: state.clone(),
            submit,
            palette,
        }
        .into_any_element();
    }
    workspace_page::page(state, submit, palette)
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
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let amber = frame_palette().warning_ink;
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
        .text_size(px(tokens::LABEL.size))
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
        .text_size(px(tokens::LABEL.size))
        .text_color(rgb(palette.secondary_ink))
        .child("Dot")
}

pub(crate) fn dot_status_badge(
    id: &str,
    status: &str,
    palette: crate::presentation::ShellPalette,
) -> Stateful<Div> {
    let owned = id.to_owned();
    let (dot, ink) = match status {
        "Active" => (palette.success_graphic, palette.success_ink),
        "Waiting on approval" | "Waiting on input" => {
            (palette.warning_graphic, palette.warning_ink)
        }
        "Error" => (palette.danger_graphic, palette.danger_ink),
        _ => (palette.subtle, palette.secondary_ink),
    };
    div()
        .scene_probe(&owned)
        .debug_selector({
            let selector = owned.clone();
            move || selector.clone()
        })
        .id(owned)
        .flex()
        .flex_none()
        .self_center()
        .items_center()
        .gap(px(6.))
        .text_size(px(tokens::LABEL.size))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(rgb(ink))
        .child(div().size(px(6.)).rounded_full().bg(rgb(dot)))
        .child(status.to_lowercase())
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
                                palette.danger_graphic,
                                palette.danger_graphic,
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
                                .bg(rgb(palette.sheet))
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
                            .bg(rgb(palette.sheet))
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
                            .bg(rgb(palette.sheet))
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

pub fn pending_inputs(
    state: &ui::State,
    palette: crate::presentation::ShellPalette,
    submit: Rc<dyn Fn(Intent)>,
    interaction: &TranscriptUi,
) -> impl IntoElement {
    let mut panel = div()
        .id("pending-inputs")
        .role(Role::Group)
        .aria_label("Pending messages")
        .flex()
        .flex_col()
        .flex_none()
        .min_w_0()
        .text_size(px(13.))
        .line_height(px(18.))
        .text_color(rgb(palette.secondary_ink))
        .max_h(px(144.))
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
            panel = panel
                .bg(rgb(palette.sheet))
                .border_1()
                .border_color(rgb(palette.divider))
                .rounded(px(8.))
                .px_3()
                .py_1()
                .child(
                    div()
                        .flex_none()
                        .py_1()
                        .child(format!("Pending messages ({})", items.len())),
                );
            for item in items {
                let mut row = div()
                    .id(format!("pending-row-{}", item.id))
                    .flex()
                    .items_center()
                    .flex_none()
                    .min_w_0()
                    .gap_2()
                    .h(px(36.))
                    .border_t_1()
                    .border_color(rgb(palette.divider))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(rgb(palette.ink))
                            .child(
                                crate::view::safe_text(
                                    crate::view::recorded_context(&item.text)
                                        .map_or(item.text.as_str(), |(question, _)| question),
                                )
                                .replace(['\n', '\r'], " "),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .child(match item.delivery {
                                PendingDelivery::Queue => "Queued",
                                PendingDelivery::Steer => "Steering · next step",
                            }),
                    )
                    .children(queued_actions(
                        state,
                        interaction,
                        &submit,
                        ("pending", &item.id),
                        &[Queued::Edit],
                        palette,
                    ));
                if !state.chat.pending_input_busy {
                    for (label, action) in [
                        ("Remove", PendingInputAction::Remove),
                        ("Steer", PendingInputAction::Steer),
                    ] {
                        if action == PendingInputAction::Steer
                            && item.delivery == PendingDelivery::Steer
                        {
                            continue;
                        }
                        let button_id = format!("{label}-{}", item.id);
                        let aria = format!("{label} pending message");
                        if let Some(revision) = actionable_revision {
                            let submit = submit.clone();
                            let session_id = session.id.clone();
                            let message_id = item.id.clone();
                            row = row.child(
                                desk::pill(
                                    button_id,
                                    label,
                                    if action == PendingInputAction::Remove {
                                        desk::Tone::Danger
                                    } else {
                                        desk::Tone::Quiet
                                    },
                                    32.,
                                    palette,
                                    Rc::new(move || {
                                        submit(Intent::ChangePendingInput {
                                            revision,
                                            session_id: session_id.clone(),
                                            message_id: message_id.clone(),
                                            action: action.clone(),
                                        })
                                    }),
                                )
                                .aria_label(aria),
                            );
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

pub(crate) fn transcript_loading(
    palette: crate::presentation::ShellPalette,
    animate: bool,
) -> impl IntoElement {
    let dot = desk::dot(palette.accent_graphic, 7.);
    div()
        .id("transcript-loading")
        .debug_selector(|| "transcript-loading".into())
        .role(Role::Status)
        .flex()
        .flex_col()
        .gap_3()
        .py_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(14.))
                .text_color(rgb(palette.secondary_ink))
                .child(if animate {
                    crate::gpui_host::motion::breathe(dot, "transcript-progress".into(), None)
                } else {
                    dot.into_any_element()
                })
                .child("Opening the conversation…"),
        )
        .children([(0, 420.), (1, 560.), (2, 300.)].map(|(index, width)| {
            crate::gpui_host::motion::shimmer(
                ElementId::Name(format!("transcript-skeleton-{index}").into()),
                px(width),
                palette,
            )
        }))
}

fn response_failure(
    id: &str,
    reason: &str,
    palette: crate::presentation::ShellPalette,
) -> Stateful<Div> {
    let selector = format!("response-failure-{id}");
    div()
        .id(selector.clone())
        .debug_selector(move || selector)
        .role(Role::Status)
        .min_w_0()
        .w_full()
        .text_color(rgb(palette.danger_ink))
        .aria_label(said(reason.to_owned()))
        .child(reason.to_owned())
}

pub(crate) fn transcript_failure(
    error: &str,
    palette: crate::presentation::ShellPalette,
    submit: Rc<dyn Fn(Intent)>,
) -> Stateful<Div> {
    div()
        .id("transcript-failure")
        .role(Role::Alert)
        .aria_label(said(crate::view::safe_text(error)))
        .flex()
        .flex_none()
        .items_center()
        .gap_3()
        .px_3()
        .py_2()
        .text_color(rgb(palette.secondary_ink))
        .text_size(px(14.))
        .child(div().min_w_0().child(crate::view::safe_text(error)))
        .child(
            desk::pill(
                "transcript-retry".into(),
                "Retry",
                desk::Tone::Primary,
                32.,
                palette,
                Rc::new(move || submit(Intent::Refresh)),
            )
            .aria_label("Retry loading conversation"),
        )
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
    let bottom_inset = interaction.take_bottom_inset();
    interaction.begin(
        state.connection.revision(),
        state.chat.selected_session.as_deref(),
        state
            .chat
            .session
            .as_ref()
            .and_then(|session| session.directory.as_deref()),
        state.chat.artifact.is_some(),
        Some(submit.clone()),
        palette.selection,
    );
    interaction.observe(state);
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(
            transcript_focus::history_scroll(state, interaction, &submit, "Transcript")
                .scene_probe("transcript-scroll")
                .child(conversation_inset().child(transcript_rows(
                    state,
                    presentation,
                    palette,
                    animate,
                    submit.clone(),
                    save_attachment,
                    interaction,
                )))
                .child(div().flex_none().h(px(bottom_inset))),
        )
        .children(
            artifact_viewer::artifact_drawer_view(state, submit, palette)
                .filter(|_| interaction.drawer_floats()),
        )
        .children(transcript_focus::history_status(state, palette))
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
        .gap_4()
        .w_full()
        .min_w_0()
        .text_size(px(14.))
        .line_height(px(22.));
    let display_phase = transcript_focus::displayed_phase(state);
    let mut confirmed_ids = std::collections::HashSet::new();
    if let Read::Failed(error) = &state.chat.transcript {
        panel = panel.child(transcript_failure(error, palette, submit.clone()));
    }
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
            return panel.child(transcript_loading(palette, animate));
        }
        Read::Failed(_) if state.chat.outbox.is_empty() => {
            return panel;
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
        let has_older = state.chat.transcript_pages.as_ref().is_some_and(|history| {
            display_phase
                && state.chat.selected_session.as_deref() == Some(&history.page.session)
                && history.page.before.is_some()
        });
        let floor = transcript_notice::window_floor(&messages.value, has_older);
        let scope = history.map(|history| history.session_id.as_str());
        let list = transcript_notice::window(state, history.map_or(0, |history| history.list));
        let placed = transcript_notice::slots(
            scope.unwrap_or(session_key),
            list,
            &messages.value,
            records,
            floor,
        );
        let mut placements = placed.iter().cloned();
        let captured = crate::captured_origin::current(state);
        for message in &messages.value {
            confirmed_ids.insert(message.id.as_str());
            if let Some(scope) = scope
                && let Some(items) = placements.next()
            {
                panel = panel.children(transcript_notice::Stack::new(
                    scope,
                    items,
                    interaction.scroll(),
                    list,
                ));
            }
            let anchor = transcript_notice::anchor_probe(
                format!("message-{}", message.id),
                Some(message.id.as_str()),
                list,
                interaction.scroll(),
            );
            let unanswered = crate::view::unanswered(state, &messages.value, message);
            if !unanswered && crate::view::only_silence(message) {
                continue;
            }
            let selector = format!("transcript-{}-{}", messages.revision, message.id);
            let mut row = div()
                .scene_probe(&format!("transcript-message-{}", message.id))
                .debug_selector(|| selector)
                .flex()
                .flex_col()
                .gap_2()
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
                bubble = bubble.children(transcript_focus::attachment_controls(
                    state,
                    message,
                    actionable_revision,
                    &save_attachment,
                    &submit,
                    palette,
                ));
                row = row
                    .child(bubble.id(format!("bubble-{}", message.id)))
                    .child(
                        receipt_row()
                            .children(copy_button(
                                interaction,
                                &message.id,
                                crate::view::message_markdown(message),
                                palette,
                            ))
                            .children(queued_actions(
                                state,
                                interaction,
                                &submit,
                                ("message", &message.id),
                                &[Queued::Undo, Queued::Edit],
                                palette,
                            ))
                            .child(delivery_status_view(
                                &message.id,
                                message.delivery,
                                palette,
                                animate,
                            )),
                    );
            } else {
                row = row.child(agent_header(
                    &crate::view::safe_text(&message.author),
                    palette,
                ));
                for block in crate::view::transcript_blocks(message, presentation) {
                    use crate::view::TranscriptBlock;
                    match block {
                        TranscriptBlock::Video(index) => {
                            if let ui::MessagePart::Video(card) = &message.parts[index] {
                                row = row.child(video::row(
                                    state,
                                    message,
                                    card,
                                    interaction,
                                    palette,
                                    &submit,
                                ));
                            }
                        }
                        TranscriptBlock::Failure(reason) => {
                            row = row.child(response_failure(&message.id, &reason, palette));
                        }
                        TranscriptBlock::Text { index, text } => {
                            let id =
                                format!("transcript-{}-{}-{index}", messages.revision, message.id);
                            row = row.child(scoped_markdown(
                                &id,
                                &message.display_text(&text),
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
                        TranscriptBlock::Tools { index, items, .. } => {
                            row = row.child(TranscriptDisclosure {
                                id: format!("tools-{session_key}-{}-{index}", message.id).into(),
                                summary: tools_summary(&items),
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
            if unanswered {
                let selector = format!("unanswered-{}", message.id);
                row = row.child(
                    div()
                        .debug_selector(move || selector)
                        .min_w_0()
                        .w_full()
                        .text_color(rgb(palette.tertiary_ink))
                        .child(crate::view::NO_ANSWER),
                );
            }
            row = row.children(transcript_focus::captured_disclosures(
                captured,
                message,
                presentation.theme,
                &scoper,
            ));
            if !message.from_user {
                row = row.children(reply_actions(
                    state,
                    &messages.value,
                    message,
                    actionable_revision,
                    interaction,
                    palette,
                    &submit,
                ));
            }
            row = row.children(transcript_focus::large_message(
                state,
                &message.id,
                &submit,
                interaction,
                palette,
            ));
            panel = panel.child(
                row.relative()
                    .child(anchor)
                    .id(format!("message-{}", message.id)),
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
            panel = panel.children(transcript_notice::Stack::new(
                scope,
                items,
                interaction.scroll(),
                list,
            ));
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
            .id(format!("bubble-{}", item.id));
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
                .child(
                    receipt_row()
                        .children(copy_button(
                            interaction,
                            &item.id,
                            item.text.clone(),
                            palette,
                        ))
                        .child(delivery_status_view(
                            &item.id,
                            item.status,
                            palette,
                            animate,
                        )),
                ),
        );
    }
    panel.child(tracker(interaction))
}

fn tool_sections(items: &[crate::view::ToolItem]) -> Vec<Section> {
    let json = crate::reasoning_markdown::language_label("json");
    items
        .iter()
        .map(|item| {
            let mut body = Vec::new();
            if let Some(input) = &item.input {
                body.push(Section::Plain("Arguments".into()));
                body.push(Section::Code {
                    language: json,
                    text: input.clone(),
                });
            }
            if let Some(output) = &item.output {
                body.push(Section::Plain(output.clone()));
            }
            if let Some(structured) = item.card_structured() {
                body.push(Section::Plain("Structured result".into()));
                body.push(Section::Code {
                    language: json,
                    text: structured.to_owned(),
                });
            }
            if let Some(error) = &item.error {
                body.push(Section::Plain(match &error.kind {
                    Some(kind) => format!("Error ({kind}): {}", error.message),
                    None => format!("Error: {}", error.message),
                }));
            }
            let mut status = format!("{} · {}", item.status, item.source);
            if let Some(duration) = &item.duration {
                status.push_str(&format!(" · {duration}"));
            }
            Section::Tool {
                title: item.display_name.clone(),
                status,
                failed: item.error.is_some(),
                body,
            }
        })
        .collect()
}

fn tools_summary(items: &[crate::view::ToolItem]) -> String {
    let failed = items.iter().filter(|item| item.error.is_some()).count();
    let mut summary = format!(
        "Details · {} step{}",
        items.len(),
        if items.len() == 1 { "" } else { "s" }
    );
    if failed > 0 {
        summary.push_str(&format!(" · {failed} failed"));
    }
    summary
}

/// An attachment as a plain mono text line: no fill, accent ink on hover.
fn attachment_chip(
    button: Stateful<Div>,
    palette: crate::presentation::ShellPalette,
) -> Stateful<Div> {
    button
        .self_start()
        .px_0()
        .py(px(2.))
        .rounded(px(4.))
        .text_size(px(tokens::LABEL.size))
        .text_color(rgb(palette.secondary_ink))
        .hover(move |style| style.text_color(rgb(palette.current_ink)))
}

struct ReplyTarget<'a> {
    revision: u64,
    session_id: &'a str,
    message_id: &'a str,
}

pub(crate) fn receipt_row() -> Div {
    div().flex().items_center().justify_end().gap_1()
}

pub(crate) fn reply_actions(
    state: &ui::State,
    messages: &[ui::Message],
    message: &ui::Message,
    revision: Option<u64>,
    interaction: &TranscriptUi,
    palette: crate::presentation::ShellPalette,
    submit: &Rc<dyn Fn(Intent)>,
) -> Option<Stateful<Div>> {
    let footer = crate::view::reply_footer(state, messages, message)?;
    let copy = copy_button(
        interaction,
        &message.id,
        crate::view::message_markdown(message),
        palette,
    );
    let reactions = revision
        .zip(state.chat.session.as_ref())
        .map(|(revision, session)| {
            reply_reactions(
                footer,
                ReplyTarget {
                    revision,
                    session_id: &session.id,
                    message_id: &message.id,
                },
                palette,
                submit,
            )
        });
    Some(
        div()
            .id(format!("reply-actions-{}", message.id))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .children(copy)
            .children(reactions),
    )
}

fn reply_reactions(
    footer: crate::view::ReplyFooter,
    target: ReplyTarget,
    palette: crate::presentation::ShellPalette,
    submit: &Rc<dyn Fn(Intent)>,
) -> Stateful<Div> {
    use crate::gpui_host::icons::{self, Icon};
    use crate::view::Regenerate;
    let button = |name: &str,
                  glyph: Icon,
                  label: &str,
                  pressed: Option<bool>,
                  reaction: Option<ui::Reaction>| {
        let id = format!("reply-{name}-{}", target.message_id);
        let ink = match (reaction, pressed) {
            (None, _) => palette.tertiary_ink,
            (Some(_), Some(true)) => palette.accent_graphic,
            (Some(_), _) => palette.secondary_ink,
        };
        let body = icons::icon(glyph, tokens::ICON_ROW, ink);
        let element = match reaction {
            Some(reaction) => {
                let submit = submit.clone();
                let intent = Intent::React {
                    revision: target.revision,
                    session_id: target.session_id.to_owned(),
                    message_id: target.message_id.to_owned(),
                    reaction,
                };
                action_button_with_body(
                    id,
                    body,
                    label.to_owned(),
                    pressed,
                    Rc::new(move || submit(intent.clone())),
                )
            }
            None => div()
                .scene_probe(&id)
                .debug_selector(|| id.clone())
                .id(id)
                .role(Role::Button)
                .aria_label(format!("{label}, unavailable"))
                .child(body),
        };
        element
            .flex()
            .items_center()
            .justify_center()
            .size(px(tokens::CONTROL_DENSE))
            .p_0()
            .rounded(px(tokens::RADIUS_CONTROL))
            .tooltip(icons::hint(label, palette))
    };
    let rate = |rating: ui::Rating| {
        Some(ui::Reaction::Rate(
            (footer.rating != Some(rating)).then_some(rating),
        ))
    };
    div()
        .id(format!("reply-reactions-{}", target.message_id))
        .role(Role::Group)
        .aria_label("Reply reactions")
        .flex()
        .flex_wrap()
        .items_center()
        .gap_1()
        .child(button(
            "up",
            Icon::ThumbUp,
            "Good reply",
            Some(footer.rating == Some(ui::Rating::Up)),
            rate(ui::Rating::Up),
        ))
        .child(button(
            "down",
            Icon::ThumbDown,
            "Bad reply",
            Some(footer.rating == Some(ui::Rating::Down)),
            rate(ui::Rating::Down),
        ))
        .when(footer.regenerate != Regenerate::Hidden, |row| {
            row.child(button(
                "regenerate",
                Icon::Refresh,
                "Regenerate reply",
                None,
                (footer.regenerate == Regenerate::Ready).then_some(ui::Reaction::Regenerate),
            ))
        })
        .when_some(footer.note, |row, note| {
            row.child(
                div()
                    .text_size(px(tokens::METADATA.size))
                    .text_color(rgb(palette.danger_ink))
                    .child(note),
            )
        })
}

fn agent_header(author: &str, palette: crate::presentation::ShellPalette) -> Div {
    desk::agent_name(author, palette).pt_2()
}

enum Section {
    Markdown(String),
    Plain(String),
    Code {
        language: &'static str,
        text: String,
    },
    Tool {
        title: String,
        status: String,
        failed: bool,
        body: Vec<Section>,
    },
}

fn section_element(
    section: Section,
    id: String,
    theme: &'static str,
    scoper: Option<Scoper>,
) -> AnyElement {
    match section {
        Section::Markdown(text) => {
            scoped_markdown(&id, &text, theme, "Reasoning table", scoper.as_ref())
                .into_any_element()
        }
        Section::Plain(text) => {
            let (markdown, links) = crate::reasoning_markdown::plain_text_links(&text);
            TranscriptText {
                id: id.into(),
                scope: scoper.map(|scoper| scoper.scope("0", "0", text.clone(), None)),
                text: text.into(),
                markdown,
                links,
            }
            .into_any_element()
        }
        Section::Code { language, text } => ReasoningCode {
            id: id.into(),
            language,
            theme,
            scope: scoper.map(|scoper| scoper.scope("0", "0", fenced(language, &text), None)),
            text: text.into(),
        }
        .into_any_element(),
        Section::Tool {
            title,
            status,
            failed,
            body,
        } => ToolWell {
            id: id.into(),
            title,
            status,
            failed,
            body,
            theme,
            scoper,
        }
        .into_any_element(),
    }
}

fn window_palette(window: &Window, theme: &'static str) -> crate::presentation::ShellPalette {
    crate::presentation::shell_palette(
        theme,
        matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        ),
    )
}

#[derive(IntoElement)]
struct ToolWell {
    id: SharedString,
    title: String,
    status: String,
    failed: bool,
    body: Vec<Section>,
    theme: &'static str,
    scoper: Option<Scoper>,
}

impl RenderOnce for ToolWell {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = window_palette(window, self.theme);
        let state = window.use_keyed_state(format!("{}-output", self.id), cx, |_, _| false);
        let open = *state.read(cx);
        let toggle = state.clone();
        let keyboard = state.clone();
        let has_body = !self.body.is_empty();
        let label = if open { "Hide output" } else { "Load output" };
        let output_id = format!("{}-output", self.id);
        let toggle_id = format!("{}-toggle", self.id);
        let id = self.id.clone();
        div()
            .id(self.id.clone())
            .flex()
            .flex_col()
            .min_w_0()
            .rounded(px(8.))
            .overflow_hidden()
            .bg(rgb(palette.recess))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_3()
                    .h(px(40.))
                    .bg(rgb(palette.hover))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .font_family(desk::MONO)
                            .text_size(px(13.))
                            .text_color(rgb(palette.ink))
                            .child(desk::glyph(desk::Glyph::Terminal, palette.secondary_ink))
                            .child(div().min_w_0().truncate().child(self.title)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(tokens::LABEL.size))
                            .text_color(rgb(if self.failed {
                                palette.danger_ink
                            } else {
                                palette.secondary_ink
                            }))
                            .child(self.status),
                    ),
            )
            .when(has_body, |well| {
                well.child(
                    div()
                        .id(toggle_id.clone())
                        .debug_selector(|| toggle_id)
                        .role(Role::Button)
                        .aria_label(label)
                        .aria_expanded(open)
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(px(36.))
                        .text_size(px(13.))
                        .text_color(rgb(palette.secondary_ink))
                        .hover(move |style| style.text_color(rgb(palette.ink)))
                        .focus_visible(move |style| {
                            style.shadow(crate::gpui_host::shell::glow(palette))
                        })
                        .child(label)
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
                            toggle.update(cx, |open, cx| {
                                *open = !*open;
                                cx.notify();
                            });
                            cx.stop_propagation();
                        }),
                )
            })
            .when(open, |well| {
                well.child(
                    div()
                        .debug_selector(|| output_id)
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .gap_2()
                        .px_3()
                        .pb_3()
                        .children(self.body.into_iter().enumerate().map(|(index, section)| {
                            let scoper = self
                                .scoper
                                .as_ref()
                                .map(|scoper| scoper.nested(&index.to_string()));
                            section_element(
                                section,
                                format!("{id}-body-{index}"),
                                self.theme,
                                scoper,
                            )
                        })),
                )
            })
    }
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
        let palette = window_palette(window, self.theme);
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
            .gap_2()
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
                    .flex()
                    .items_center()
                    .gap_2()
                    .py_1()
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .text_color(rgb(palette.secondary_ink))
                    .hover(move |style| style.text_color(rgb(palette.ink)))
                    .focus_visible(move |style| {
                        style.shadow(crate::gpui_host::shell::glow(palette))
                    })
                    .child(desk::glyph(
                        if open {
                            desk::Glyph::ChevronDown
                        } else {
                            desk::Glyph::ChevronRight
                        },
                        palette.secondary_ink,
                    ))
                    .when(self.reasoning, |row| row.child(reasoning_icon()))
                    .child(self.summary.clone())
                    .when(self.reasoning, |row| {
                        let state = if open { "open" } else { "closed" };
                        let hint = format!("{}-hint-{state}", self.id);
                        row.child(
                            div()
                                .debug_selector(move || hint)
                                .text_color(rgb(palette.tertiary_ink))
                                .child(if open { "Hide details" } else { "Show details" }),
                        )
                    })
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
                                section_element(section, id, self.theme, scoper)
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

    let mut body = div().flex().flex_col().min_w_0().gap_1();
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
                        .w_full()
                        .when_some(heading_level, |heading, level| {
                            let size = match level {
                                1 => 20.,
                                2 => 18.,
                                _ => 16.,
                            };
                            heading
                                .text_size(px(size))
                                .line_height(px(size + 8.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                        })
                        .child(content),
                )
            }
            Block::Rule { quote_depth } => quoted_reasoning_block(
                quote_depth,
                div().h(px(1.)).w_full().bg(rgb(frame_palette().divider)),
            ),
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
            .border_color(rgb(frame_palette().divider))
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
        .scene_probe("reading-table")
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
        .w_full()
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
                    .w(gpui::relative(1. / alignment.len().max(1) as f32))
                    .min_w_0()
                    .overflow_hidden()
                    .flex_none()
                    .flex()
                    .items_start()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .when(row == 0, |cell| {
                        cell.bg(rgb(frame_palette().chrome))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                    })
                    .border_color(rgb(frame_palette().divider))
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

struct HighlightedCode {
    text: SharedString,
    language: &'static str,
    palette: crate::presentation::ShellPalette,
    spans: Vec<(std::ops::Range<usize>, crate::reasoning_markdown::Style)>,
}

struct ReasoningCodeState {
    highlight: std::cell::RefCell<Option<HighlightedCode>>,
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
                highlight: Default::default(),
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
        let markdown = {
            let mut saved = controls.highlight.borrow_mut();
            if let Some(entry) = saved.as_ref().filter(|entry| {
                entry.text == self.text
                    && entry.language == self.language
                    && entry.palette == palette
            }) {
                entry.spans.clone()
            } else {
                let spans =
                    crate::reasoning_syntax::styled_spans(self.language, &self.text, &palette);
                *saved = Some(HighlightedCode {
                    text: self.text.clone(),
                    language: self.language,
                    palette,
                    spans: spans.clone(),
                });
                spans
            }
        };
        let wrap_state = state.clone();
        let clipboard = self.text.clone();
        let code_region = format!("{}-code", self.id);
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap_2()
            .p_3()
            .rounded(px(8.))
            .bg(rgb(palette.recess))
            .child(
                div().flex().flex_wrap().items_center().gap_2().font_family(desk::MONO).text_size(px(12.)).text_color(rgb(palette.secondary_ink)).child(self.language)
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
                        div().font_family(desk::MONO).text_size(px(12.)).line_height(px(18.))
                            .when(!wrapped, |text| text.flex_none().whitespace_nowrap())
                            .when(wrapped, |text| text.flex_1().min_w_0().whitespace_normal())
                            .child(TranscriptText { id: self.id, scope: self.scope, text: self.text, markdown, links: Vec::new() }),
                    ),
            )
    }
}

#[cfg(test)]
pub(crate) mod spoken_log {
    thread_local! {
        static IDS: std::cell::RefCell<Vec<gpui::SharedString>> = std::cell::RefCell::default();
    }

    pub(crate) fn record(id: &gpui::SharedString) {
        IDS.with_borrow_mut(|ids| ids.push(id.clone()));
    }

    pub(crate) fn take() -> Vec<gpui::SharedString> {
        IDS.take()
    }

    pub(crate) fn names() -> Vec<String> {
        take()
            .iter()
            .map(|id| match id.strip_prefix("said-") {
                Some(name) => name.to_owned(),
                None => id.splitn(3, '-').nth(2).unwrap_or_default().to_owned(),
            })
            .collect()
    }
}

#[cfg(test)]
pub(crate) mod node_log {
    use gpui::Styled as _;

    thread_local! {
        static NODES: std::cell::RefCell<Vec<String>> = std::cell::RefCell::default();
    }

    pub(crate) fn probe() -> impl gpui::IntoElement {
        gpui::canvas(
            |_, window, _| {
                window.with_global_id("node-log".into(), |id, _| {
                    NODES.with_borrow_mut(|nodes| nodes.push(format!("{:?}", &**id)));
                });
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0()
    }

    pub(crate) fn take() -> Vec<String> {
        NODES.take()
    }
}

#[cfg(test)]
mod conversation_layout_tests {
    use super::*;
    use gpui::{Context, MouseButton, TestAppContext, px, size};

    struct Paging {
        state: ui::State,
        actions: Rc<std::cell::RefCell<Vec<Intent>>>,
        interaction: TranscriptUi,
    }

    impl Render for Paging {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let actions = self.actions.clone();
            let Read::Ready(messages) = &self.state.chat.transcript else {
                unreachable!()
            };
            let units = crate::atelier::units(&messages.value, false);
            div().size_full().flex().flex_col().child(focus_sheet(
                &self.state,
                &units,
                None,
                None,
                Default::default(),
                crate::presentation::shell_palette("dark", true),
                false,
                Rc::new(move |intent| actions.borrow_mut().push(intent)),
                Rc::new(|_, _, _, _| {}),
                &self.interaction,
            ))
        }
    }

    fn prompt(index: u64) -> ui::Message {
        ui::Message {
            id: format!("msg_{index}"),
            created: index,
            streaming: false,
            author: "You".into(),
            text: format!("Prompt {index}"),
            from_user: true,
            delivery: ui::DeliveryStatus::Sent,
            parts: vec![],
            rating: None,
        }
    }

    fn paging(count: u64) -> Paging {
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_fixture".into());
        state.chat.transcript = ui::Read::Ready(ui::AtRevision {
            revision: 4,
            value: (10..10 + count).map(prompt).collect(),
        });
        state.chat.transcript_pages = Some(ui::TranscriptPages {
            revision: 4,
            generation: 0,
            loading: false,
            error: None,
            prepend: 0,
            reading: Default::default(),
            page: crate::workspace::transcript_paging::Page::parse(
                &serde_json::json!({
                    "session": {"id":"ses_fixture"}, "sourceEpoch":"epoch",
                    "watermark":{"aggregateID":"ses_fixture","seq":3},
                    "before":"cursor", "messages":[],
                }),
                "ses_fixture",
            )
            .unwrap(),
        });
        state.chat.transcript_pages.as_mut().unwrap().page.paged = true;
        Paging {
            state,
            actions: Rc::default(),
            interaction: TranscriptUi::default(),
        }
    }

    fn wheel(cx: &mut gpui::VisualTestContext, delta: gpui::ScrollDelta) {
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(72.), px(104.)),
            delta,
            ..Default::default()
        });
        cx.run_until_parked();
    }

    fn pixels(dy: f32) -> gpui::ScrollDelta {
        gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(dy)))
    }

    fn page_update(
        view: &gpui::Entity<Paging>,
        cx: &mut gpui::VisualTestContext,
        change: impl FnOnce(&mut ui::State),
    ) {
        view.update(cx, |fixture, cx| {
            change(&mut fixture.state);
            cx.notify();
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn shortened_assistant_original_stays_literal_and_rebinds_on_reconnect(
        cx: &mut TestAppContext,
    ) {
        let mut fixture = paging(0);
        let original =
            "https://example.test/report\n\n```ycoding-ui\n{\"op\":\"create\"}\n```\n\nผลลัพธ์";
        let session = "ses_fixture";
        let mut snapshot = crate::Workspace::project_transcript(
            crate::workspace::transcript_paging::Page::parse(
                &serde_json::json!({
                    "session":{"id":session}, "sourceEpoch":"epoch",
                    "watermark":{"aggregateID":session,"seq":3},
                    "messages":[{"type":"assistant","id":"msg_a","agent":"build",
                        "time":{"created":1,"completed":2},"metadata":{"ycoding.shortened":true},
                        "content":[],"finish":"stop"}]
                }),
                session,
            )
            .unwrap(),
        )
        .unwrap();
        let Read::Ready(rows) = &mut fixture.state.chat.transcript else {
            unreachable!()
        };
        rows.value.push(crate::application::ui_transcript_message(
            snapshot.messages.pop().unwrap(),
        ));
        let history = fixture.state.chat.transcript_pages.as_mut().unwrap();
        history.page = snapshot.page;
        history.reading.part = Some(ui::LargePart {
            message: "msg_a".into(),
            slice: Some(std::sync::Arc::new(ui::MessageSlice {
                revision: "a".into(),
                text: original.into(),
                offset: 0,
                next: Some(original.len() as u64),
                total: original.len() as u64 + 300,
            })),
            ..Default::default()
        });
        let actions = fixture.actions.clone();
        let selection = fixture.interaction.clone();
        let (view, cx) = cx.add_window_view(move |_, _| fixture);
        cx.simulate_resize(size(px(560.), px(840.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("focus-reply-msg_a").is_none());
        assert!(cx.debug_bounds("transcript-link").is_none());
        let text = cx.debug_bounds("message-part-text-msg_a-0").unwrap();
        selection.select_all();
        assert_eq!(selection.selected_markdown().as_deref(), Some(original));
        let next = cx.debug_bounds("message-part-next-msg_a").unwrap();
        assert!(next.top() >= text.bottom());
        page_update(&view, cx, |state| {
            state.connection.phase = ui::ConnectionPhase::Reconnecting;
            state.connection.generation += 1;
        });
        assert_eq!(cx.debug_bounds("message-part-text-msg_a-0").unwrap(), text);
        cx.simulate_click(next.center(), Default::default());
        assert!(actions.borrow().is_empty());
        page_update(&view, cx, |state| {
            state.connection.phase = ui::ConnectionPhase::Ready {
                revision: 5,
                version: "test".into(),
                pid: 2,
            };
        });
        cx.simulate_click(next.center(), Default::default());
        assert!(actions.borrow().is_empty());
        page_update(&view, cx, |state| {
            let history = state.chat.transcript_pages.as_mut().unwrap();
            history.revision = 5;
            history.generation = state.connection.generation;
            let Read::Ready(rows) = &mut state.chat.transcript else {
                unreachable!()
            };
            rows.revision = 5;
        });
        let rebound = cx.debug_bounds("message-part-next-msg_a").unwrap();
        cx.simulate_click(rebound.center(), Default::default());
        assert_eq!(
            actions.borrow().as_slice(),
            &[Intent::ReadMessagePart {
                revision: 5,
                session_id: session.into(),
                message: "msg_a".into(),
                offset: original.len() as u64,
            }]
        );
        page_update(&view, cx, |state| {
            let reading = &mut state.chat.transcript_pages.as_mut().unwrap().reading;
            let part = reading.part.as_mut().unwrap();
            part.wanted = original.len() as u64;
            part.request = Some(3);
        });
        assert_eq!(cx.debug_bounds("message-part-text-msg_a-0").unwrap(), text);
        cx.simulate_click(rebound.center(), Default::default());
        assert_eq!(actions.borrow().len(), 1);
        page_update(&view, cx, |state| {
            let reading = &mut state.chat.transcript_pages.as_mut().unwrap().reading;
            let part = reading.part.as_mut().unwrap();
            part.request = None;
            part.error = Some("The connection changed.".into());
        });
        assert_eq!(cx.debug_bounds("message-part-text-msg_a-0").unwrap(), text);
        let retry = cx.debug_bounds("message-part-again-msg_a").unwrap();
        cx.simulate_click(retry.center(), Default::default());
        assert_eq!(actions.borrow().len(), 2);
        assert_eq!(actions.borrow()[1], actions.borrow()[0]);
    }

    #[gpui::test]
    fn generated_video_focus_refreshes_one_visible_job_and_never_uses_attachments(
        cx: &mut TestAppContext,
    ) {
        use crate::ui_state_tests::{CLIP, image_state, video_call, video_receipt};
        use serde_json::json;
        let mut fixture = paging(0);
        let job = video_receipt(CLIP, 2, "generating");
        fixture.state = image_state(json!([
            video_call("clip", job.clone()),
            video_call("again", job)
        ]));
        let actions = fixture.actions.clone();
        let (view, cx) = cx.add_window_view(move |_, _| fixture);
        cx.simulate_resize(size(px(640.), px(680.)));
        cx.run_until_parked();
        let key = "generated-video-msg_art-clip-0";
        let original = cx.debug_bounds(key).expect("video job card");
        assert!(cx.debug_bounds("generated-video-msg_art-again-0").is_none());
        assert!(
            cx.debug_bounds("generated-video-msg_art-clip-0-play")
                .is_none()
        );
        assert_eq!(actions.borrow().len(), 1, "one fresh status read on reopen");
        page_update(&view, cx, |_| {});
        assert_eq!(cx.debug_bounds(key), Some(original));
        assert_eq!(actions.borrow().len(), 1);
        page_update(&view, cx, |state| {
            state.connection.phase = ui::ConnectionPhase::Reconnecting
        });
        assert!(
            cx.debug_bounds("generated-video-msg_art-clip-0-cancel")
                .is_none()
        );
        assert!(actions.borrow().iter().all(|intent| !matches!(
            intent,
            Intent::Send(_) | Intent::PreviewImage { .. } | Intent::Stop { .. }
        )));
    }

    #[gpui::test]
    fn generated_video_hidden_window_retires_its_watch_without_another_frame(
        cx: &mut TestAppContext,
    ) {
        use crate::{
            ui_state_tests::{CLIP, image_state, video_call, video_receipt},
            video::Command,
        };
        let mut fixture = paging(0);
        let job = video_receipt(CLIP, 2, "generating");
        fixture.state = image_state(serde_json::json!([video_call("clip", job)]));
        let actions = fixture.actions.clone();
        let (view, cx) = cx.add_window_view(move |_, _| fixture);
        cx.run_until_parked();
        assert!(matches!(
            actions.borrow().as_slice(),
            [Intent::Video(Command::Watch(..))]
        ));
        cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
        cx.run_until_parked();
        assert!(
            matches!(actions.borrow().as_slice(), [Intent::Video(Command::Watch(owner,token)),
            Intent::Video(Command::Leave(previous,old))] if owner == previous && old == token)
        );
        cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
        page_update(&view, cx, |_| {});
        assert!(
            matches!(actions.borrow().as_slice(), [Intent::Video(Command::Watch(owner,token)),
            Intent::Video(Command::Leave(..)), Intent::Video(Command::Watch(current,new))]
            if owner == current && new > token)
        );
    }

    #[gpui::test]
    fn generated_video_inactive_stale_and_unowned_cards_never_request_media(
        cx: &mut TestAppContext,
    ) {
        use crate::ui_state_tests::{CLIP, image_state, video_call, video_receipt};
        use serde_json::json;
        let mut fixture = paging(0);
        let job = video_receipt(CLIP, 2, "completed");
        fixture.state = image_state(json!([video_call("clip", job)]));
        fixture.state.chat.selected_session = Some("ses_other".into());
        let actions = fixture.actions.clone();
        let (view, cx) = cx.add_window_view(move |_, _| fixture);
        cx.run_until_parked();
        page_update(&view, cx, |state| {
            state.chat.selected_session = Some("ses_art".into());
            state.chat.transcript_refresh_error = Some("stale".into());
        });
        page_update(&view, cx, |state| {
            state.chat.transcript_refresh_error = None;
            state.connection.generation += 1;
        });
        page_update(&view, cx, |state| {
            state.connection.generation -= 1;
            state.page = ui::Page::Settings;
        });
        assert!(actions.borrow().is_empty());
        assert!(
            cx.debug_bounds("generated-video-msg_art-clip-0-play")
                .is_none()
        );
        assert!(
            cx.debug_bounds("generated-video-msg_art-clip-0-save")
                .is_none()
        );
    }

    #[gpui::test]
    fn generated_image_focus_opens_original_returns_focus_and_keeps_its_anchor(
        cx: &mut TestAppContext,
    ) {
        use crate::ui_state_tests::{image_call, image_result, image_state, webp_fixture};
        let (digest, bytes) = webp_fixture();
        let mut fixture = paging(0);
        fixture.state = image_state(serde_json::json!([image_call(image_result(
            &digest,
            bytes.len()
        ))]));
        fixture.state.chat.image_previews.push(ui::ImagePreview {
            revision: 4,
            session_id: "ses_art".into(),
            message_id: "msg_art".into(),
            digest: digest.clone(),
            status: ui::ImageStatus::Ready {
                mime: "image/webp".into(),
                bytes: bytes.into(),
            },
        });
        let actions = fixture.actions.clone();
        let reused = Rc::new(std::cell::RefCell::new(Vec::new()));
        let received = reused.clone();
        fixture.interaction.reuse_image = Some(Rc::new(move |selection| {
            received.borrow_mut().push(selection)
        }));
        let (view, cx) = cx.add_window_view(move |_, _| fixture);
        cx.simulate_resize(size(px(620.), px(550.)));
        cx.run_until_parked();
        let button = "generated-image-msg_art-draw-0";
        let dialog = "viewer-dialog-generated-image-msg_art-draw-0";
        let open = cx
            .debug_bounds(button)
            .expect("the reopened image is a button");
        for key in [
            "generated-image-msg_art-draw-0-save",
            "generated-image-msg_art-draw-0-reuse",
        ] {
            let bounds = cx.debug_bounds(key).unwrap();
            assert!(
                bounds.size.height >= px(32.) && bounds.size.width >= px(32.),
                "{key}: {bounds:?}"
            );
        }
        cx.simulate_click(open.center(), Default::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds(dialog).unwrap().size.width > open.size.width);
        assert!(cx.debug_bounds("generated-original").is_some());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds(dialog).is_none());
        assert_eq!(cx.debug_bounds(button), Some(open));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(cx.debug_bounds(dialog).is_some());
        let close = cx.debug_bounds("generated-original-close").unwrap();
        cx.simulate_click(close.center(), Default::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds(dialog).is_none());
        assert_eq!(cx.debug_bounds(button), Some(open));
        cx.simulate_keystrokes("space");
        cx.run_until_parked();
        assert!(cx.debug_bounds(dialog).is_some());
        cx.simulate_click(gpui::point(px(2.), px(2.)), Default::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds(dialog).is_none());
        assert_eq!(cx.debug_bounds(button), Some(open));
        let reuse = cx
            .debug_bounds("generated-image-msg_art-draw-0-reuse")
            .unwrap();
        cx.simulate_click(reuse.center(), Default::default());
        assert_eq!(reused.borrow().len(), 1);
        assert_eq!(reused.borrow()[0].session, "ses_art");
        assert_eq!(reused.borrow()[0].message, "msg_art");
        assert_eq!(reused.borrow()[0].digest, digest);
        page_update(&view, cx, |state| {
            state.chat.selected_session = Some("ses_other".into())
        });
        assert!(cx.debug_bounds(button).is_none());
        assert!(actions.borrow().is_empty());
    }

    #[gpui::test]
    fn generated_image_save_only_keeps_one_thumbnail_and_never_refetches(cx: &mut TestAppContext) {
        use crate::ui_state_tests::{
            image_call, image_result, image_save_call, image_state, webp_fixture,
        };
        use serde_json::json;
        let (digest, bytes) = webp_fixture();
        let mut save = image_save_call();
        save["state"]["input"]["references"][0]["attachmentURI"] =
            json!(format!("ycoding-attachment://sha256/{digest}"));
        let original = image_call(image_result(&digest, bytes.len()));
        let mut fixture = paging(0);
        fixture.state = image_state(json!([original, save]));
        fixture.state.chat.image_previews.push(ui::ImagePreview {
            revision: 4,
            session_id: "ses_art".into(),
            message_id: "msg_art".into(),
            digest,
            status: ui::ImageStatus::Ready {
                mime: "image/webp".into(),
                bytes: bytes.into(),
            },
        });
        let actions = fixture.actions.clone();
        let (view, cx) = cx.add_window_view(move |_, _| fixture);
        cx.run_until_parked();
        assert!(cx.debug_bounds("generated-image-msg_art-draw-0").is_some());
        assert!(cx.debug_bounds("generated-image-msg_art-save-0").is_none());
        page_update(&view, cx, |state| *state = image_state(json!([save])));
        assert!(
            cx.debug_bounds("generated-image-msg_art-save-0-load")
                .is_none()
        );
        assert!(
            cx.debug_bounds("generated-image-msg_art-save-0-save")
                .is_none()
        );
        assert!(
            cx.debug_bounds("generated-image-msg_art-save-0-reuse")
                .is_none()
        );
        assert!(actions.borrow().is_empty());
    }

    #[gpui::test]
    fn generated_image_focus_stops_only_the_active_session(cx: &mut TestAppContext) {
        use crate::ui_state_tests::{image_call, image_state};
        let mut call = image_call(serde_json::Value::Null);
        call["state"] = serde_json::json!({"status":"running","input":{"operation":"edit", "prompt":"private-brief"}});
        let mut fixture = paging(0);
        fixture.state = image_state(serde_json::json!([call]));
        fixture.state.chat.session.as_mut().unwrap().running = true;
        let actions = fixture.actions.clone();
        let (view, cx) = cx.add_window_view(move |_, _| fixture);
        cx.run_until_parked();
        let stop = cx
            .debug_bounds("generated-image-msg_art-draw-stop")
            .expect("Stop image editing");
        cx.simulate_click(stop.center(), Default::default());
        assert_eq!(
            actions.borrow().as_slice(),
            &[Intent::Stop {
                revision: 4,
                session_id: "ses_art".into()
            }]
        );
        page_update(&view, cx, |state| {
            state.connection.phase = ui::ConnectionPhase::Reconnecting
        });
        assert!(
            cx.debug_bounds("generated-image-msg_art-draw-stop")
                .is_none()
        );
        assert_eq!(actions.borrow().len(), 1);
    }

    #[gpui::test]
    fn response_repair_focus_keeps_execute_in_details_and_requested_json_in_the_reply_live_and_on_reopen(
        cx: &mut TestAppContext,
    ) {
        use serde_json::json;

        let session = "ses_fixture";
        let thought = "**Comparing model inventory**";
        let input = json!({"code":"return 42"});
        let output = r#"{"value":42}"#;
        let example = format!("execute {input}\n{output}\n\n```json\n{output}\n```");
        let question = "Show the call as literal text and the result as JSON.";
        let mut overlay = crate::live_overlay::TranscriptOverlay::default();
        let mut messages = vec![ui::Message {
            text: question.into(),
            ..prompt(10)
        }];
        for (kind, mut data) in [
            (
                "session.reasoning.delta",
                json!({"ordinal":0, "delta":thought}),
            ),
            (
                "session.tool.input.started",
                json!({"callID":"call_1", "name":"execute"}),
            ),
            (
                "session.tool.input.delta",
                json!({"callID":"call_1", "delta":input.to_string()}),
            ),
            (
                "session.tool.progress",
                json!({"callID":"call_1", "content":[{"type":"text", "text":output}]}),
            ),
        ] {
            data["sessionID"] = json!(session);
            data["assistantMessageID"] = json!("msg_step");
            overlay.observe_event(&json!({"type":kind,"data":data}), Some(session));
        }
        overlay.apply_to_messages(session, &mut messages);
        let mut fixture = paging(0);
        let actions = fixture.actions.clone();
        let interaction = fixture.interaction.clone();
        fixture.state.chat.transcript = Read::Ready(ui::AtRevision {
            revision: 4,
            value: messages,
        });
        let (view, cx) = cx.add_window_view(move |_, _| fixture);
        cx.simulate_resize(size(px(960.), px(900.)));
        let check_tool = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            assert!(cx.debug_bounds("focus-prompt-msg_10").is_some());
            assert!(
                cx.debug_bounds("reasoning-ses_fixture-msg_step-0-summary")
                    .is_some()
            );
            assert!(cx.debug_bounds("focus-tool-msg_step-call_1-chip").is_some());
            assert!(
                cx.debug_bounds("focus-tool-msg_step-call_1-output")
                    .is_none()
            );
            assert!(cx.debug_bounds("focus-reply-msg_step").is_none());
            assert!(cx.debug_bounds("message-copy-msg_step").is_none());
        };
        check_tool(cx);
        interaction.select_all();
        assert_eq!(interaction.selected_markdown().as_deref(), Some(question));
        assert!(overlay.observe_event(
            &json!({"type":"session.text.delta", "data":{
                "sessionID":session, "assistantMessageID":"msg_answer", "ordinal":0, "delta":example
            }}),
            Some(session)
        ));
        page_update(&view, cx, |state| {
            let Read::Ready(messages) = &mut state.chat.transcript else {
                unreachable!()
            };
            overlay.apply_to_messages(session, &mut messages.value);
            assert_eq!(messages.value.last().unwrap().text, example);
        });
        check_tool(cx);
        assert!(cx.debug_bounds("focus-reply-msg_answer").is_some());
        let raw = json!({
            "sourceEpoch":"epoch", "session":{"id":session}, "watermark":{"aggregateID":session,"seq":9},
            "messages":[
                {"id":"msg_10", "type":"user", "time":{"created":1}, "text":question},
                {"id":"msg_step", "type":"assistant", "agent":"architech", "time":{"created":2,"completed":3},"content":[
                    {"type":"reasoning", "text":thought},
                    {"type":"tool", "id":"call_1", "name":"execute", "state":{"status":"completed", "input":input, "result":output}}
                ]},
                {"id":"msg_answer", "type":"assistant", "agent":"architech", "time":{"created":4,"completed":5},"content":[{"type":"text", "text":example}]}
            ]
        });
        let page = crate::workspace::transcript_paging::Page::parse(&raw, session).unwrap();
        let snapshot = crate::Workspace::project_transcript(page).unwrap();
        overlay.reconcile_snapshot(session, &snapshot.page.messages);
        let mut messages = snapshot
            .messages
            .into_iter()
            .map(crate::application::ui_transcript_message)
            .collect();
        overlay.apply_to_messages(session, &mut messages);
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0].text, question);
        assert!(messages[1].text.is_empty());
        assert_eq!(
            crate::atelier::units(&messages, false)[0].answer.as_deref(),
            Some(example.as_str())
        );
        page_update(&view, cx, |state| {
            state.chat.transcript = Read::Ready(ui::AtRevision {
                revision: 4,
                value: messages,
            });
        });
        check_tool(cx);
        let copy = cx.debug_bounds("message-copy-msg_answer").unwrap();
        cx.simulate_click(copy.center(), Default::default());
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some(example)
        );
        let chip = cx.debug_bounds("focus-tool-msg_step-call_1-chip").unwrap();
        cx.simulate_click(chip.center(), Default::default());
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("focus-tool-msg_step-call_1-output")
                .is_some()
        );
        assert!(cx.debug_bounds("focus-reply-msg_step").is_none());
        interaction.select_all();
        let disclosed = interaction.selected_markdown().unwrap();
        assert!(disclosed.contains("\"code\": \"return 42\""));
        assert!(disclosed.matches(output).count() >= 3);
        assert!(actions.borrow().is_empty());
    }

    #[gpui::test]
    fn pagination_focus_pulls_at_the_top_keeps_the_reader_and_returns_to_live(
        cx: &mut TestAppContext,
    ) {
        let fixture = paging(30);
        let actions = fixture.actions.clone();
        let scroll = fixture.interaction.scroll().clone();
        let (view, cx) = cx.add_window_view(move |_, _| fixture);
        cx.simulate_resize(size(px(600.), px(300.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("more-transcript").is_none());
        assert!(cx.debug_bounds("first-transcript").is_none());
        wheel(cx, pixels(-120.));
        wheel(cx, pixels(30.));
        assert!(scroll.offset().y < px(0.));
        assert!(
            actions.borrow().is_empty(),
            "reading away from the top is local"
        );
        wheel(cx, pixels(200.));
        assert!(
            matches!(&actions.borrow()[..], [Intent::MoreTranscript { revision: 4, session_id, place }] if session_id == "ses_fixture" && *place == ycoding_client::transcript::Place::Before("cursor".into()))
        );
        let before = cx.debug_bounds("focus-prompt-msg_10").unwrap().top();
        page_update(&view, cx, |state| {
            state.chat.transcript_pages.as_mut().unwrap().loading = true
        });
        wheel(cx, pixels(48.));
        assert_eq!(actions.borrow().len(), 1);
        assert_eq!(
            cx.debug_bounds("focus-prompt-msg_10").unwrap().top(),
            before
        );
        page_update(&view, cx, |state| {
            let history = state.chat.transcript_pages.as_mut().unwrap();
            history.loading = false;
            history.prepend += 1;
            history.page.before = Some("next".into());
            let Read::Ready(rows) = &mut state.chat.transcript else {
                unreachable!()
            };
            rows.value.splice(0..0, (5..10).map(prompt));
            rows.value.push(ui::Message {
                streaming: true,
                from_user: false,
                text: "Live answer".into(),
                ..prompt(40)
            });
        });
        assert!((cx.debug_bounds("focus-prompt-msg_10").unwrap().top() - before).abs() <= px(1.));
        assert!(scroll.offset().y < px(0.));
        wheel(cx, gpui::ScrollDelta::Lines(gpui::point(0., 1000.)));
        assert!(
            matches!(&actions.borrow()[..], [_, Intent::MoreTranscript {place, ..}] if *place == ycoding_client::transcript::Place::Before("next".into()))
        );
        page_update(&view, cx, |state| {
            let history = state.chat.transcript_pages.as_mut().unwrap();
            history.prepend += 1;
            history.page.before = None;
            let Read::Ready(rows) = &mut state.chat.transcript else {
                unreachable!()
            };
            rows.value.splice(0..0, (0..5).map(prompt));
        });
        wheel(cx, pixels(4000.));
        assert!(cx.debug_bounds("focus-prompt-msg_0").unwrap().top() < px(100.));
        assert_eq!(actions.borrow().len(), 2);
        let jump = cx.debug_bounds("focus-jump-to-live").unwrap();
        cx.simulate_click(jump.center(), Default::default());
        cx.run_until_parked();
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        assert_eq!(actions.borrow().len(), 2);
    }

    #[gpui::test]
    fn pagination_short_chat_needs_an_upward_pull_and_retries_only_on_current_history(
        cx: &mut TestAppContext,
    ) {
        let fixture = paging(0);
        let actions = fixture.actions.clone();
        let (view, cx) = cx.add_window_view(move |_, _| fixture);
        cx.simulate_resize(size(px(600.), px(300.)));
        wheel(cx, pixels(-35.));
        wheel(cx, gpui::ScrollDelta::Lines(gpui::point(10., 0.)));
        assert!(actions.borrow().is_empty());
        wheel(cx, pixels(35.));
        assert_eq!(actions.borrow().len(), 1);
        page_update(&view, cx, |state| {
            state.chat.transcript_pages.as_mut().unwrap().error = Some("Page unavailable".into());
        });
        assert_eq!(actions.borrow().len(), 1);
        wheel(cx, pixels(35.));
        assert_eq!(actions.borrow().len(), 2);
        page_update(&view, cx, |state| state.connection.generation += 1);
        wheel(cx, pixels(35.));
        page_update(&view, cx, |state| {
            state.connection.generation = 0;
            state.chat.selected_session = Some("ses_elsewhere".into());
        });
        wheel(cx, pixels(35.));
        assert_eq!(actions.borrow().len(), 2);
    }

    #[gpui::test]
    fn pagination_keyboard_pages_the_focused_transcript_without_selecting_a_message(
        cx: &mut TestAppContext,
    ) {
        let fixture = paging(1);
        let actions = fixture.actions.clone();
        let (_, cx) = cx.add_window_view(move |_, _| fixture);
        cx.simulate_resize(size(px(600.), px(300.)));
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("pageup");
        assert!(
            matches!(&actions.borrow()[..], [Intent::MoreTranscript {revision: 4, session_id, place}] if session_id == "ses_fixture" && *place == ycoding_client::transcript::Place::Before("cursor".into()))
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
                    rating: None,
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

    #[gpui::test]
    fn action_button_preserves_pointer_keyboard_and_disabled_behavior(cx: &mut TestAppContext) {
        struct Fixture {
            count: Rc<std::cell::Cell<usize>>,
            disabled_count: Rc<std::cell::Cell<usize>>,
        }

        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let count = self.count.clone();
                let disabled_count = self.disabled_count.clone();
                let palette = crate::presentation::shell_palette("dark", true);
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(action_button(
                        "shared-action-button".into(),
                        "Run".into(),
                        "Run action".into(),
                        None,
                        Rc::new(move || count.set(count.get() + 1)),
                    ))
                    .child(composer_button(
                        "disabled-composer-button",
                        ComposerButton::Send,
                        false,
                        palette,
                        Rc::new(move || disabled_count.set(disabled_count.get() + 1)),
                    ))
            }
        }

        let count = Rc::new(std::cell::Cell::new(0));
        let disabled_count = Rc::new(std::cell::Cell::new(0));
        let count_view = count.clone();
        let disabled_view = disabled_count.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Fixture {
            count: count_view,
            disabled_count: disabled_view,
        });

        let enabled_bounds = cx.debug_bounds("shared-action-button").unwrap();
        cx.simulate_click(enabled_bounds.center(), Default::default());
        assert_eq!(count.get(), 1);

        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        assert_eq!(count.get(), 2);
        cx.simulate_keystrokes("space");
        assert_eq!(count.get(), 3);

        let disabled_bounds = cx.debug_bounds("disabled-composer-button").unwrap();
        cx.simulate_click(disabled_bounds.center(), Default::default());
        assert_eq!(disabled_count.get(), 0);
    }
}

#[cfg(test)]
pub(crate) mod recorded {
    use super::{Intent, Rc};
    use std::cell::RefCell;
    use std::collections::BTreeSet;

    thread_local! {
        static BRANCH_READS: RefCell<BTreeSet<(u64, String)>> = const { RefCell::new(BTreeSet::new()) };
    }

    pub(crate) fn submit(sent: &Rc<RefCell<Vec<Intent>>>) -> Rc<dyn Fn(Intent)> {
        let sent = sent.clone();
        Rc::new(move |intent| match intent {
            Intent::ReadBranch {
                connection,
                session,
            } => {
                BRANCH_READS.with_borrow_mut(|reads| reads.insert((connection, session)));
            }
            intent => sent.borrow_mut().push(intent),
        })
    }

    pub(crate) fn branch_reads() -> BTreeSet<(u64, String)> {
        BRANCH_READS.with_borrow(Clone::clone)
    }
}

#[cfg(test)]
mod branch_tests {
    use super::{Rc, branch_text, recorded, ui};
    use std::cell::RefCell;

    #[test]
    fn a_branch_reads_as_the_name_and_says_unknown_only_without_one() {
        let sent = Rc::new(RefCell::new(Vec::new()));
        let submit = recorded::submit(&sent);
        let mut state = ui::State::default();
        assert_eq!(branch_text(&state, "ses_a", None, &submit), "Unknown");
        assert!(recorded::branch_reads().is_empty());
        assert_eq!(
            branch_text(&state, "ses_a", Some(7), &submit),
            "Reading\u{2026}"
        );
        assert_eq!(
            recorded::branch_reads().into_iter().collect::<Vec<_>>(),
            [(7, "ses_a".to_owned())]
        );
        for (read, shown) in [
            (ui::Branch::Reading, "Reading\u{2026}"),
            (ui::Branch::Known("feat/child".into()), "feat/child"),
            (ui::Branch::Unknown, "Unknown"),
        ] {
            state.branches.insert("ses_b".into(), read);
            assert_eq!(branch_text(&state, "ses_b", Some(7), &submit), shown);
        }
        assert_eq!(recorded::branch_reads().len(), 1);
        assert!(sent.borrow().is_empty());
    }
}

#[cfg(test)]
mod spoken_tests {
    use super::*;
    use crate::gpui_view::spoken_log;

    fn palette() -> crate::presentation::ShellPalette {
        crate::presentation::shell_palette("dark", true)
    }

    #[test]
    fn text_repeated_in_one_frame_gets_distinct_ids_that_hold_across_frames() {
        let name = gpui::SharedString::from("Diff unavailable for this file.");
        begin_spoken_frame();
        let first = [spoken_id(&name), spoken_id(&name)];
        assert_ne!(first[0], first[1]);
        begin_spoken_frame();
        assert_eq!([spoken_id(&name), spoken_id(&name)], first);
    }

    #[test]
    fn a_failed_reply_or_load_is_heard_with_its_reason() {
        spoken_log::take();
        let _reply = response_failure("msg_1", "Provider refused the request", palette());
        assert_eq!(spoken_log::names(), ["Provider refused the request"]);
        let _load = transcript_failure("Conversation read timed out", palette(), Rc::new(|_| {}));
        assert_eq!(spoken_log::names(), ["Conversation read timed out"]);
    }

    #[test]
    fn a_lost_connection_is_heard_with_its_title_and_message_once() {
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Failed("health connection refused".into());
        spoken_log::take();
        let _banner = connection_banner(&state, palette(), Rc::new(|_| {}));
        let names = spoken_log::names();
        for text in ["Couldn't reach the backend", "health connection refused"] {
            assert_eq!(
                names.iter().filter(|name| *name == text).count(),
                1,
                "{names:?}"
            );
        }
    }
}
