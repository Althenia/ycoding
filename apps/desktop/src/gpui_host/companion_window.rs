use std::rc::Rc;

use async_channel::Sender;
use gpui::{
    AnyElement, AnyWindowHandle, App, Context, Entity, FontWeight, Role, Subscription, Task,
    WeakEntity, Window, div, prelude::*, px, rgb,
};

use super::{Action, Root, shell};
use crate::{
    gpui_input::{Input, InputCommand, InputEvent},
    gpui_view::SceneProbe as _,
    presentation::ShellPalette,
    ui::{self, MessagePart, State},
    view,
};

const REPLY_CHARS: usize = 320;
const PLACEHOLDER: &str = "Draft a follow-up…";

/// The selected Session as the companion window reads it: only reported, confirmed state.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Brief {
    pub session_id: String,
    pub title: String,
    pub workspace: Option<String>,
    pub status: Option<shell::Tone>,
    pub reply: Option<Reply>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Reply {
    pub text: String,
    pub age: Option<String>,
}

pub(super) fn brief(state: &State, now: u64) -> Option<Brief> {
    let row = state.chat.session.as_ref()?;
    let status = if row.waiting {
        Some(shell::Tone::Waiting)
    } else if row.running {
        Some(shell::Tone::Running)
    } else {
        row.status_known.then_some(shell::Tone::Idle)
    };
    // The newest reply text, read the way the Board reads a unit's answer.
    let reply = view::displayable(&state.chat.transcript, &state.connection).and_then(|messages| {
        messages
            .iter()
            .filter(|message| !message.from_user)
            .flat_map(|message| {
                std::iter::once(message.text.as_str())
                    .chain(message.parts.iter().filter_map(|part| match part {
                        MessagePart::Text(text) | MessagePart::Reply { text, .. } => {
                            Some(text.as_str())
                        }
                        _ => None,
                    }))
                    .filter(|text| !text.trim().is_empty())
                    .map(move |text| (message.display_text(text), message.created))
            })
            .next_back()
    });
    Some(Brief {
        session_id: row.id.clone(),
        title: view::safe_text(&row.title),
        workspace: row.directory.as_deref().map(shell::basename),
        status,
        reply: reply.map(|(text, created)| {
            let text = view::safe_text(text.trim());
            Reply {
                text: if text.chars().nth(REPLY_CHARS).is_some() {
                    text.chars().take(REPLY_CHARS).chain(['…']).collect()
                } else {
                    text
                },
                age: shell::relative_time(now, created),
            }
        }),
    })
}

fn follow_up(field: AnyElement, palette: ShellPalette, send: Rc<dyn Fn()>) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap_3()
        .child(div().flex_1().min_w_0().h(px(36.)).child(field))
        .child(crate::gpui_view::composer_button(
            "companion-window-send",
            crate::gpui_view::ComposerButton::Send,
            true,
            palette,
            send,
        ))
        .into_any_element()
}

/// The companion card: Session title, state, the latest reply, a follow-up field and the way
/// back to the main window.
pub(super) fn card(
    brief: Option<&Brief>,
    view: &str,
    execution: Option<ui::ExecutionMode>,
    palette: ShellPalette,
    field: AnyElement,
    notice: Option<&str>,
    open: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let mono = shell::mono;
    let kicker = format!("COMPANION · {}", view.to_uppercase());
    let open = Rc::new(open);
    div()
        .id("companion-window-card")
        .font_family(crate::fonts::SANS_FAMILY)
        .font_weight(crate::fonts::body_weight())
        .scene_probe("companion-window-card")
        .debug_selector(|| "companion-window-card".into())
        .role(Role::Group)
        .aria_label("Session companion")
        .size_full()
        .flex()
        .flex_col()
        .gap_4()
        .p(px(24.))
        .bg(rgb(palette.sheet))
        .text_color(rgb(palette.ink))
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap_4()
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(crate::presentation::tokens::LABEL.size))
                                .text_color(rgb(palette.current_ink))
                                .child(kicker),
                        )
                        .child(
                            div()
                                .debug_selector(|| "companion-window-title".into())
                                .font_family(crate::fonts::SANS_FAMILY)
                                .text_size(px(28.))
                                .line_height(px(34.))
                                .truncate()
                                .child(brief.map_or_else(
                                    || "No Session selected".to_owned(),
                                    |brief| brief.title.clone(),
                                )),
                        )
                        .children(brief.and_then(|brief| brief.workspace.clone()).map(
                            |workspace| {
                                mono()
                                    .text_size(px(13.))
                                    .text_color(rgb(palette.secondary_ink))
                                    .child(workspace)
                            },
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .flex_col()
                        .items_end()
                        .gap_2()
                        .children(brief.and_then(|brief| brief.status).map(|tone| {
                            let label = match tone {
                                shell::Tone::Running => "running",
                                shell::Tone::Waiting => "needs you",
                                shell::Tone::Idle => "idle",
                            };
                            shell::state_label(label, tone, palette)
                        }))
                        .children(execution.map(|mode| {
                            let (label, ink) = match mode {
                                ui::ExecutionMode::Sandboxed => {
                                    ("sandboxes enforced", palette.secondary_ink)
                                }
                                ui::ExecutionMode::FullAccess => {
                                    ("full access", palette.warning_ink)
                                }
                            };
                            div().text_size(px(12.)).text_color(rgb(ink)).child(label)
                        })),
                ),
        )
        .children(brief.and_then(|brief| brief.reply.clone()).map(|reply| {
            div()
                .debug_selector(|| "companion-window-reply".into())
                .flex()
                .flex_col()
                .gap_2()
                .p(px(18.))
                .rounded(px(8.))
                .bg(rgb(palette.chrome))
                .border_1()
                .border_color(rgb(palette.divider))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .text_size(px(crate::presentation::tokens::LABEL.size))
                        .text_color(rgb(palette.secondary_ink))
                        .child("latest reply")
                        .children(reply.age),
                )
                .child(
                    div()
                        .text_size(px(15.))
                        .line_height(px(22.))
                        .child(reply.text),
                )
        }))
        .when(brief.is_some(), |card| {
            card.child(
                div()
                    .debug_selector(|| "companion-window-field".into())
                    .flex()
                    .items_center()
                    .gap_3()
                    .h(px(48.))
                    .pl(px(14.))
                    .pr(px(16.))
                    .rounded(px(8.))
                    .bg(rgb(palette.recess))
                    .border_l_2()
                    .border_color(rgb(palette.accent_graphic))
                    .child(field),
            )
        })
        .children(notice.map(|notice| {
            div()
                .debug_selector(|| "companion-window-notice".into())
                .text_size(px(13.))
                .text_color(rgb(palette.secondary_ink))
                .child(notice.to_owned())
        }))
        .child(div().flex_1())
        .child(
            div().flex().justify_end().child(shell::text_action(
                div()
                    .id("companion-window-open")
                    .debug_selector(|| "companion-window-open".into())
                    .role(Role::Button)
                    .aria_label("Open in main window")
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .font_weight(FontWeight::MEDIUM)
                    .on_key_down({
                        let open = open.clone();
                        move |event, window, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                open(window, cx);
                                cx.stop_propagation();
                            }
                        }
                    })
                    .on_click(move |_, window, cx| open(window, cx))
                    .child("Open in main window →"),
                palette,
            )),
        )
}

/// A second native window that follows the main window's selected Session.
pub(super) struct CompanionWindow {
    root: WeakEntity<Root>,
    main: AnyWindowHandle,
    sender: Sender<Action>,
    field: Result<Input, String>,
    notice: Option<&'static str>,
    submit: async_channel::Sender<()>,
    _root: Subscription,
    _submits: Task<()>,
}

impl CompanionWindow {
    pub(super) fn new(
        root: Entity<Root>,
        main: AnyWindowHandle,
        sender: Sender<Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (submit, submits) = async_channel::unbounded::<()>();
        let enter = submit.clone();
        let field = Input::attach(
            window,
            cx,
            "Follow-up draft. Enter sends to the selected Session.",
            false,
            std::rc::Rc::new(move |event| match event {
                InputEvent::Command {
                    command: InputCommand::Enter,
                    shift: false,
                } => enter.try_send(()).is_ok(),
                _ => false,
            }),
        )
        .map(|field| field.with_placeholder(PLACEHOLDER));
        let submits = cx.spawn_in(window, async move |this, cx| {
            while submits.recv().await.is_ok() {
                if this.update(cx, |this, cx| this.submit(cx)).is_err() {
                    break;
                }
            }
        });
        let mut previous = std::sync::Weak::new();
        let mut chrome = None;
        let subscription = cx.observe(&root, move |_, root, cx| {
            let Some(desktop) = root.read(cx).0.as_ref() else {
                cx.notify();
                return;
            };
            let next = std::sync::Arc::downgrade(&desktop.state);
            let display = (
                desktop.appearance,
                desktop.atelier_view,
                desktop.mirror_inputs(),
            );
            if !previous.ptr_eq(&next) || chrome != Some(display) {
                previous = next;
                chrome = Some(display);
                cx.notify();
            }
        });
        Self {
            root: root.downgrade(),
            main,
            sender,
            field,
            notice: None,
            submit,
            _root: subscription,
            _submits: submits,
        }
    }

    /// Whether the native follow-up field attached to this window.
    pub(super) fn ready(&self) -> Result<(), String> {
        self.field.as_ref().map(|_| ()).map_err(Clone::clone)
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let Ok(field) = &self.field else {
            return;
        };
        let text = field.text();
        let Some(session) = self.root.upgrade().and_then(|root| {
            let desktop = root.read(cx).0.as_ref()?;
            brief(&desktop.state, shell::now_ms()).map(|brief| brief.session_id)
        }) else {
            return;
        };
        if text.trim().is_empty() {
            return;
        }
        self.notice = None;
        let _ = self
            .sender
            .try_send(Action::CompanionFollowUp { session, text });
    }

    /// Settles a follow-up the main window accepted or refused.
    pub(super) fn settle(&mut self, outcome: Result<(), &'static str>) {
        match outcome {
            Ok(()) => {
                if let Ok(field) = &self.field {
                    field.set_text("");
                }
                self.notice = None;
            }
            Err(notice) => self.notice = Some(notice),
        }
    }
}

impl Render for CompanionWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(feature = "visual-fixture")]
        super::visual_fixture::start_frame(window);
        crate::gpui_view::begin_spoken_frame();
        let Some(root) = self.root.upgrade() else {
            window.remove_window();
            return div().into_any_element();
        };
        let Some(desktop) = root.read(cx).0.as_ref() else {
            return div().into_any_element();
        };
        let dark = matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        );
        let palette = crate::presentation::shell_palette(desktop.appearance.theme, dark);
        crate::gpui_view::begin_frame(
            palette,
            super::motion_enabled(desktop.appearance.animations, window, cx),
        );
        let brief = brief(&desktop.state, shell::now_ms());
        let execution = brief
            .as_ref()
            .and(desktop.current_companion_policy())
            .map(|policy| policy.execution);
        let main = self.main;
        let submit = self.submit.clone();
        let field = match &self.field {
            Ok(field) if !desktop.mirror_inputs() => {
                field.set_editable(brief.is_some());
                field.view().into_any_element()
            }
            Ok(field) => {
                let text = field.text();
                div()
                    .p_2()
                    .truncate()
                    .text_color(rgb(if text.is_empty() {
                        palette.tertiary_ink
                    } else {
                        palette.ink
                    }))
                    .child(if text.is_empty() {
                        PLACEHOLDER.to_owned()
                    } else {
                        view::safe_text(&text)
                    })
                    .into_any_element()
            }
            Err(_) => div().into_any_element(),
        };
        card(
            brief.as_ref(),
            desktop.atelier_view.label(),
            execution,
            palette,
            follow_up(
                field,
                palette,
                Rc::new(move || {
                    let _ = submit.try_send(());
                }),
            ),
            self.notice,
            move |_, cx| {
                let _ = main.update(cx, |_, window, cx| {
                    super::activate_interactive_window(window, cx)
                });
            },
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected(messages: Vec<ui::Message>) -> State {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 3,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_1".into());
        state.chat.session = Some(row(Some("/work/atlas"), true));
        state.chat.transcript = ui::Read::Ready(ui::AtRevision {
            revision: 3,
            value: messages,
        });
        state
    }

    fn row(directory: Option<&str>, status_known: bool) -> ui::SessionRow {
        ui::SessionRow {
            id: "ses_1".into(),
            title: "Release checklist".into(),
            directory: directory.map(str::to_owned),
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known,
            running: false,
            waiting: false,
        }
    }

    fn message(id: &str, from_user: bool, text: &str, parts: Vec<MessagePart>) -> ui::Message {
        ui::Message {
            id: id.into(),
            created: 1_800_000_000_000,
            streaming: false,
            author: if from_user { "You" } else { "build" }.into(),
            text: text.into(),
            from_user,
            delivery: ui::DeliveryStatus::Read,
            parts,
            rating: None,
        }
    }

    #[test]
    fn the_brief_reads_the_selected_session_and_its_latest_reply_text() {
        let state = connected(vec![
            message("m1", true, "Tighten the checklist", Vec::new()),
            message("m2", false, "Earlier", Vec::new()),
            message(
                "m3",
                false,
                "",
                vec![
                    MessagePart::Text("Consolidated the gates.".into()),
                    MessagePart::Text("  ".into()),
                ],
            ),
            message("m4", true, "Thanks", Vec::new()),
        ]);
        let brief = brief(&state, 1_800_000_010_000).expect("a selected Session");
        assert_eq!(brief.session_id, "ses_1");
        assert_eq!(brief.title, "Release checklist");
        assert_eq!(brief.workspace.as_deref(), Some("atlas"));
        assert_eq!(brief.status, Some(shell::Tone::Idle));
        assert_eq!(
            brief.reply,
            Some(Reply {
                text: "Consolidated the gates.".into(),
                age: Some("just now".into()),
            })
        );
    }

    #[test]
    fn the_brief_reports_running_and_waiting_and_omits_an_unknown_status() {
        let mut state = connected(Vec::new());
        let session = state.chat.session.as_mut().expect("session");
        session.running = true;
        assert_eq!(
            brief(&state, 0).and_then(|brief| brief.status),
            Some(shell::Tone::Running)
        );
        let session = state.chat.session.as_mut().expect("session");
        session.waiting = true;
        assert_eq!(
            brief(&state, 0).and_then(|brief| brief.status),
            Some(shell::Tone::Waiting)
        );
        state.chat.session = Some(row(None, false));
        let brief = brief(&state, 0).expect("a selected Session");
        assert_eq!(brief.status, None, "an unreported status is omitted");
        assert_eq!(brief.workspace, None);
        assert_eq!(brief.reply, None, "no reply is shown before one exists");
    }

    #[test]
    fn the_brief_needs_a_confirmed_session_and_bounds_the_reply() {
        let long = "x".repeat(REPLY_CHARS + 40);
        let mut state = connected(vec![message("m1", false, &long, Vec::new())]);
        let reply = brief(&state, 0)
            .and_then(|brief| brief.reply)
            .expect("reply");
        assert_eq!(reply.text.chars().count(), REPLY_CHARS + 1);
        assert!(reply.text.ends_with('…'));
        assert_eq!(reply.age, None, "an unknown clock reports no age");
        state.connection.phase = ui::ConnectionPhase::Connecting;
        assert_eq!(
            brief(&state, 0).and_then(|brief| brief.reply),
            None,
            "an unconfirmed transcript is not shown"
        );
        state.chat.session = None;
        assert_eq!(brief(&state, 0), None);
    }

    #[gpui::test]
    fn the_card_shows_the_session_reply_field_and_the_way_back(cx: &mut gpui::TestAppContext) {
        let state = connected(vec![message("m1", false, "Done.", Vec::new())]);
        let brief = brief(&state, 1_800_000_010_000);
        let palette = crate::presentation::shell_palette("dark", true);
        let opened = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = opened.clone();
        let sent = std::rc::Rc::new(std::cell::Cell::new(0));
        let sends = sent.clone();
        let (_, cx) = cx.add_window_view(move |_, _| {
            let sends = sends.clone();
            Card(Some((
                brief.clone(),
                palette,
                std::rc::Rc::new(move || sends.set(sends.get() + 1)),
                std::rc::Rc::new(move || flag.set(true)),
            )))
        });
        cx.run_until_parked();
        for selector in [
            "companion-window-card",
            "companion-window-title",
            "companion-window-reply",
            "companion-window-field",
            "companion-window-open",
        ] {
            assert!(cx.debug_bounds(selector).is_some(), "{selector} renders");
        }
        assert!(cx.debug_bounds("companion-window-notice").is_none());
        let send = cx.debug_bounds("companion-window-send").expect("send icon");
        assert_eq!(send.size.width, send.size.height);
        assert!(send.size.width >= px(32.));
        cx.simulate_click(send.center(), gpui::Modifiers::none());
        assert_eq!(sent.get(), 1, "the send icon submits like Enter");
        assert!(!opened.get());
        cx.update(|window, cx| window.focus_prev(cx));
        cx.simulate_keystrokes("enter");
        assert!(
            opened.replace(false),
            "the link accepts keyboard activation"
        );
        let open = cx.debug_bounds("companion-window-open").expect("open link");
        cx.simulate_click(open.center(), gpui::Modifiers::none());
        assert!(opened.get(), "the link returns to the main window");
    }

    type CardInput = (
        Option<Brief>,
        ShellPalette,
        std::rc::Rc<dyn Fn()>,
        std::rc::Rc<dyn Fn()>,
    );

    struct Card(Option<CardInput>);

    impl Render for Card {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let Some((brief, palette, send, open)) = self.0.clone() else {
                return div().into_any_element();
            };
            card(
                brief.as_ref(),
                "Focus",
                Some(ui::ExecutionMode::Sandboxed),
                palette,
                follow_up(div().into_any_element(), palette, send),
                None,
                move |_, _| open(),
            )
            .into_any_element()
        }
    }
}
