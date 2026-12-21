use super::*;
use crate::gpui_host::icons::{Icon, icon};
use crate::presentation::ShellPalette;
use gpui::FontWeight;
use std::collections::HashSet;

const VISIBLE: usize = 2;
const RECENT: usize = 8;
const MORE: &str = "Recent activity";

struct Event {
    message: usize,
    key: String,
    at: u64,
    title: String,
    detail: String,
    failed: bool,
}

fn preview(value: &str) -> String {
    let line = value.trim().lines().next().unwrap_or_default();
    view::safe_text(&line.chars().take(160).collect::<String>())
}

fn events(messages: &[ui::Message]) -> Vec<Event> {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for (index, message) in messages.iter().enumerate().rev() {
        if message.delivery == ui::DeliveryStatus::Sending || message.compaction().is_some() {
            continue;
        }
        let failure = message.parts.last().and_then(|part| match part {
            ui::MessagePart::Failure { message, completed } => Some((message, *completed)),
            _ => None,
        });
        if !message.streaming
            && (!message.text.trim().is_empty() || message.from_user || failure.is_some())
            && seen.insert(message.id.clone())
        {
            let reply = message.parts.iter().rev().find_map(|part| match part {
                ui::MessagePart::Reply {
                    completed, failed, ..
                } => Some((*completed, *failed)),
                _ => None,
            });
            let (completed, failed) = failure
                .map(|(_, at)| (at, true))
                .or(reply)
                .unwrap_or_default();
            rows.push(Event {
                message: index,
                key: message.id.clone(),
                at: completed.unwrap_or(message.created),
                title: if let Some((reason, _)) = failure {
                    preview(reason)
                } else if message.text.trim().is_empty() {
                    "Prompt".into()
                } else {
                    preview(&message.text)
                },
                detail: if message.from_user {
                    "Prompt sent".into()
                } else if failed {
                    "Response failed".into()
                } else {
                    preview(&message.author)
                },
                failed,
            });
            if rows.len() == RECENT {
                break;
            }
        }
        for attempt in crate::atelier::Attempt::all(std::slice::from_ref(message)).rev() {
            let ui::MessagePart::Tool { time, status, .. } = attempt.part else {
                continue;
            };
            if !matches!(
                status.as_str(),
                "completed" | "failed" | "error" | "cancelled" | "canceled"
            ) {
                continue;
            }
            let key = attempt.key();
            if !seen.insert(key.clone()) {
                continue;
            }
            let mut detail = crate::companion::words(attempt.status);
            if let Some(summary) = attempt.summary {
                detail.push_str(" · ");
                detail.push_str(&summary);
            }
            rows.push(Event {
                message: index,
                key,
                at: time
                    .completed
                    .or(time.ran)
                    .or(time.created)
                    .unwrap_or(message.created),
                title: preview(&attempt.title),
                detail,
                failed: matches!(attempt.status, "failed" | "error"),
            });
            if rows.len() == RECENT {
                return rows;
            }
        }
    }
    rows
}

pub(super) fn heading(id: &'static str, title: &'static str, palette: ShellPalette) -> Div {
    div()
        .scene_probe(id)
        .text_size(px(17.))
        .line_height(px(20.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(palette.ink))
        .child(title)
}

fn stamp(at: u64) -> String {
    if at == 0 {
        return "No timestamp".into();
    }
    let minutes = at / 60_000;
    format!("{:02}:{:02} UTC", minutes / 60 % 24, minutes % 60)
}

impl Desktop {
    pub(super) fn follow_activity(
        &mut self,
        owner: Owner,
        key: String,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        if self.opening_session.is_some()
            || !self.inspector_open()
            || self.visible_companion_tab() != Tab::Activity
            || self.companion.usage_dock.is_some()
            || Owner::current(&self.state).as_ref() != Some(&owner)
            || self.state.chat.selected_session.as_ref() != Some(&owner.session)
            || self
                .state
                .chat
                .transcript_pages
                .as_ref()
                .is_some_and(|pages| {
                    pages.generation != owner.generation
                        || pages.revision != owner.revision
                        || pages.page.session != owner.session
                })
        {
            return;
        }
        let Some(messages) = view::visible(&self.state.chat.transcript, Some(owner.revision))
        else {
            return;
        };
        let Some(event) = events(messages).into_iter().find(|event| event.key == key) else {
            self.notice = Some("That action is no longer in this conversation.".into());
            return;
        };
        let index = event.message;
        let turn = messages[..=index]
            .iter()
            .rev()
            .find(|message| message.from_user)
            .unwrap_or(&messages[index])
            .id
            .clone();
        self.companion.expanded.retain(|label| *label != MORE);
        self.handle_companion(Action::Close, window, cx);
        self.reading.right = false;
        self.pane = Pane::Transcript;
        self.find = false;
        self.transcript_ui.dismiss_workspace();
        atelier::nav::set_reveal_key(window, cx, owner.session, None);
        self.handle(super::super::Action::AtelierSheet(turn, key), window, cx);
    }

    fn activity_button(
        &self,
        id: String,
        label: String,
        content: Div,
        action: Option<Action>,
        palette: ShellPalette,
    ) -> gpui::Stateful<Div> {
        let button = if let Some(action) = action {
            let sender = self.sender.clone();
            gpui_view::action_button_with_body(
                id,
                content,
                label,
                None,
                Rc::new(move || {
                    let _ = sender.try_send(super::super::Action::Companion(action.clone()));
                }),
            )
            .hover(move |style| style.bg(rgb(palette.hover)))
        } else {
            div()
                .scene_probe(&id)
                .id(id)
                .role(Role::Button)
                .aria_label(format!("{label}, unavailable"))
                .child(content)
        };
        button
            .w_full()
            .min_w_0()
            .rounded(px(10.))
            .bg(rgb(palette.sheet))
    }

    pub(super) fn recent_activity(&self, mut body: Div, recent: Div, palette: ShellPalette) -> Div {
        let state = self.state.as_ref();
        let owner = Owner::current(state).filter(|owner| {
            state.chat.selected_session.as_ref() == Some(&owner.session)
                && self.opening_session.is_none()
        });
        let side_chats = self
            .activity_button(
                "activity-side-chats".into(),
                "Side chats".into(),
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(15.))
                    .line_height(px(22.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(icon(Icon::Chat, 18., palette.secondary_ink))
                    .child("Side chats"),
                owner.clone().map(Action::SideChats),
                palette,
            )
            .px(px(9.))
            .py(px(10.))
            .min_h(px(42.));
        body = body.child(side_chats).child(recent);
        let mut background = div()
            .flex()
            .items_center()
            .flex_wrap()
            .justify_between()
            .child(heading("activity-background", "Background tasks", palette));
        let transcript = if matches!(state.chat.transcript, Read::Loading) {
            self.retained_transcript
                .as_deref()
                .filter(|old| old.chat.selected_session == state.chat.selected_session)
                .unwrap_or(state)
        } else {
            state
        };
        let rows = view::displayable(&transcript.chat.transcript, &state.connection)
            .map(|messages| events(messages));
        if let Some(rows) = rows.filter(|rows| !rows.is_empty()) {
            let expanded = self.companion.expanded.contains(&MORE);
            if rows.len() > VISIBLE {
                background = background.child(
                    shell::text_action(
                        self.companion_button(
                            "activity-more-events",
                            if expanded {
                                "Fewer actions"
                            } else {
                                "More actions"
                            },
                            None,
                            Action::Disclosure(MORE),
                        ),
                        palette,
                    )
                    .aria_expanded(expanded)
                    .px_0(),
                );
            }
            let owner = owner.filter(|owner| {
                view::visible(&state.chat.transcript, Some(owner.revision)).is_some()
            });
            for event in rows
                .into_iter()
                .take(if expanded { RECENT } else { VISIBLE })
            {
                let time = stamp(event.at);
                let label = format!("Open turn · {time} · {} · {}", event.title, event.detail);
                let tone = if event.failed {
                    palette.danger_graphic
                } else {
                    palette.accent_graphic
                };
                let content = column()
                    .gap(px(3.))
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(time)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(16.))
                            .line_height(px(23.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .child(event.title),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .when(event.failed, |line| {
                                line.text_color(rgb(palette.danger_ink))
                            })
                            .child(event.detail),
                    );
                body = body.child(
                    self.activity_button(
                        format!("activity-event-{}", event.key),
                        label,
                        content,
                        owner
                            .clone()
                            .map(|owner| Action::FollowActivity(owner, event.key)),
                        palette,
                    )
                    .relative()
                    .pl(px(22.))
                    .pr(px(10.))
                    .pt(px(8.))
                    .pb(px(15.))
                    .min_h(px(93.))
                    .child(
                        div()
                            .absolute()
                            .left(px(4.))
                            .top(px(17.))
                            .bottom(px(-16.))
                            .w(px(1.))
                            .bg(rgb(palette.divider)),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(1.))
                            .top(px(15.))
                            .size(px(7.))
                            .rounded_full()
                            .bg(rgb(tone)),
                    ),
                );
            }
        } else {
            body = body.child(match &state.chat.transcript {
                Read::Failed(error) => status(error, true),
                Read::Loading => status("Reading recent activity…", false),
                Read::Unavailable => status("Recent activity unavailable.", false),
                Read::Ready(_) => status("No activity yet.", false),
            });
        }
        body.child(background.pt(px(10.)))
    }
}

pub(super) fn task_row(
    glyph: Icon,
    title: &str,
    detail: &str,
    started: Option<u64>,
    (ink, dot): (u32, u32),
    expanded: bool,
    palette: ShellPalette,
) -> Div {
    let elapsed = started
        .filter(|at| *at >= 1_000_000_000_000)
        .and_then(|at| shell::now_ms().checked_sub(at))
        .map(|ms| format!("{:02}:{:02}", ms / 60_000, ms / 1000 % 60));
    div()
        .flex()
        .items_center()
        .min_w_0()
        .gap(px(10.))
        .child(
            div()
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(34.))
                .rounded(px(10.))
                .bg(shell::alpha(dot, 0.1))
                .border_1()
                .border_color(shell::alpha(dot, 0.25))
                .child(icon(glyph, 18., ink))
                .child(
                    div()
                        .absolute()
                        .bottom(px(-2.))
                        .right(px(-2.))
                        .size(px(9.))
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(palette.sheet))
                        .bg(rgb(dot)),
                ),
        )
        .child(
            column()
                .flex_1()
                .gap(px(3.))
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(14.))
                        .line_height(px(21.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(!expanded, |line| line.truncate())
                        .child(title.to_owned()),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .text_color(rgb(palette.secondary_ink))
                        .when(!expanded, |line| line.truncate())
                        .child(detail.to_owned()),
                ),
        )
        .when_some(elapsed, |row, elapsed| {
            row.child(
                shell::mono()
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(elapsed),
            )
        })
        .child(
            div()
                .text_color(rgb(palette.secondary_ink))
                .child(if expanded { "⌄" } else { "›" }),
        )
}

impl Desktop {
    pub(super) fn activity_group_link(
        &self,
        target: shell::OpsNavTarget,
        count: u64,
        palette: ShellPalette,
    ) -> gpui::Stateful<Div> {
        let sender = self.sender.clone();
        gpui_view::action_button_with_body(
            format!("activity-{}", target.id()),
            div()
                .flex()
                .min_w_0()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(target.label()),
                )
                .child(
                    shell::mono()
                        .text_size(px(12.))
                        .text_color(rgb(palette.current_ink))
                        .child(count.to_string()),
                )
                .child(div().text_color(rgb(palette.secondary_ink)).child("↗")),
            format!("Open {} · {count}", target.label()),
            None,
            Rc::new(move || {
                let _ = sender.try_send(super::super::Action::OpsNav(target));
            }),
        )
        .px_0()
        .min_h(px(26.))
        .hover(move |style| style.bg(rgb(palette.hover)))
    }
}
